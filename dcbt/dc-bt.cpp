// dc-bt - the libtorrent 2.0 torrent engine of Download Center.
//
// One session, controlled by dcd over the connection dc-bt is born with (see
// PROTOCOL.md). dcd decides which torrents run, where their data ends up and
// what is deleted. dc-bt downloads and seeds, keeps the state that libtorrent
// needs to go on, and says what is complete. It reaches the folders it works in
// by descriptors only, and never by a name.

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <climits>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

#include <dirent.h>
#include <fcntl.h>
#include <poll.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <unistd.h>

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/announce_entry.hpp>
#include <libtorrent/download_priority.hpp>
#include <libtorrent/extensions.hpp>
#include <libtorrent/extensions/smart_ban.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/extensions/ut_pex.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/operations.hpp>
#include <libtorrent/peer_info.hpp>
#include <libtorrent/read_resume_data.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/session_params.hpp>
#include <libtorrent/session_stats.hpp>
#include <libtorrent/settings_pack.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>
#include <libtorrent/version.hpp>

#include <openssl/crypto.h>
#include <openssl/x509.h>

#include "copy.h"
#include "messages.h"
#include "start.h"

#include "bits.h"
#include "found.h"
#include "guard.h"
#include "log.h"
#include "message.h"
#include "threads.h"
#include "tuning.h"

namespace lt = libtorrent;
using clk = std::chrono::steady_clock;

static char const *const DCBT_VERSION = "2.0";
static constexpr int protocol = 2;
static constexpr size_t most_message = size_t(1) << 20;
static constexpr size_t longest_url = 4096;
// The system opens a file by a path of PATH_MAX bytes at most, with the zero at
// its end, and the one of the folder comes first.
static constexpr size_t longest_path = PATH_MAX - sizeof "/proc/self/fd/65535/";
static constexpr size_t most_trackers = 2000;
// Of a torrent with the guard: each is looked up, and again when the NAS has
// another address.
static constexpr size_t most_seeds = 500;

static volatile sig_atomic_t g_stop = 0;

static void on_signal(int)
{
	int e = errno;
	g_stop = 1;
	wake();
	errno = e;
}

// dcd did what it never does. Nothing it says after that can be relied on, and
// it starts dc-bt again.
[[noreturn]] static void broken(std::string const &why)
{
	dlog("dcd broke a rule: %s", why.c_str());
	::_exit(1);
}

static std::string hex40(char const *p)
{
	static const char hx[] = "0123456789abcdef";
	std::string out;
	for (int i = 0; i < 20; ++i)
	{
		unsigned char c = (unsigned char)p[i];
		out.push_back(hx[c >> 4]);
		out.push_back(hx[c & 15]);
	}
	return out;
}

// The names of a torrent: its v1 info hash and the first 40 digits of its v2
// one, as far as it has them.
static std::vector<std::string> names_of(lt::info_hash_t const &ih)
{
	std::vector<std::string> out;
	if (ih.has_v1())
		out.push_back(hex40(ih.v1.data()));
	if (ih.has_v2())
		out.push_back(hex40(ih.v2.data()));
	return out;
}

static bool is_name(lt::info_hash_t const &ih, std::string const &name)
{
	std::vector<std::string> const all = names_of(ih);
	return std::find(all.begin(), all.end(), name) != all.end();
}

static bool is_infohash(std::string const &s)
{
	return s.size() == 40 && std::all_of(s.begin(), s.end(), [](char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'); });
}

static bool plain_name(std::string const &n)
{
	return !n.empty() && n != "." && n != ".." && n.find('/') == std::string::npos;
}

// read_fd reads a regular file from its beginning. Returns an errno.
static int read_fd(int fd, size_t most, std::vector<char> &out)
{
	struct stat st;
	if (::fstat(fd, &st) != 0)
		return errno;
	if (!S_ISREG(st.st_mode))
		return EINVAL;
	if (st.st_size > off_t(most))
		return EFBIG;
	out.resize(size_t(st.st_size));
	size_t at = 0;
	while (at < out.size())
	{
		ssize_t n = ::pread(fd, out.data() + at, out.size() - at, off_t(at));
		if (n > 0)
			at += size_t(n);
		else if (n == 0)
			break;
		else if (errno != EINTR)
			return errno;
	}
	out.resize(at);
	return 0;
}

// --- the files of a torrent ---

// dcd gives a file the number of its place in the torrent's own list. libtorrent
// puts padding files between those of a torrent with only v2 metadata, and
// counts them; its list knows of each whether it is one.
struct Numbers
{
	int count = 0;           // of dcd's
	std::vector<int> theirs; // libtorrent's number of each; empty: the same
	std::vector<int> ours;   // and the other way round, -1 for none

	Numbers() = default;
	explicit Numbers(lt::torrent_info const &ti)
	{
		lt::file_storage const &fs = ti.files();
		count = fs.num_files();
		if (ti.info_hashes().has_v1())
			return;
		for (int i = 0; i < fs.num_files(); ++i)
		{
			bool const pad = fs.pad_file_at(lt::file_index_t(i));
			ours.push_back(pad ? -1 : int(theirs.size()));
			if (!pad)
				theirs.push_back(i);
		}
		count = int(theirs.size());
	}

	int to_lt(int n) const { return theirs.empty() ? n : theirs[size_t(n)]; }
	int to_dcd(int i) const { return i < 0 ? -1 : ours.empty() ? (i < count ? i : -1) : size_t(i) < ours.size() ? ours[size_t(i)] : -1; }
};

// New paths for every file when the top folder (or the single file) of a
// torrent is called top. fs has a path of its own for each file already.
static std::map<lt::file_index_t, std::string> renames(lt::file_storage const &fs, std::string const &top)
{
	std::map<lt::file_index_t, std::string> out;
	for (lt::file_index_t i : fs.file_range())
	{
		std::string const p = fs.file_path(i);
		size_t const rest = p.find('/');
		out[i] = top + (rest == std::string::npos ? "" : p.substr(rest));
	}
	return out;
}

// The pieces that files have a part in, and how many bytes pieces are worth.
struct Layout
{
	int pieces = 0;
	std::int64_t length = 0, last = 0;         // of a piece, and of the last one
	std::vector<std::pair<int, int>> padding;  // bytes of padding in a piece

	Layout() = default;
	explicit Layout(lt::torrent_info const &ti) : pieces(ti.num_pieces()), length(ti.piece_length())
	{
		lt::file_storage const &fs = ti.files();
		last = pieces > 0 ? ti.piece_size(lt::piece_index_t(pieces - 1)) : 0;
		for (lt::file_index_t i : fs.file_range())
		{
			if (!fs.pad_file_at(i))
				continue;
			std::int64_t at = fs.file_offset(i), left = fs.file_size(i);
			while (left > 0)
			{
				std::int64_t const n = std::min(left, length - at % length);
				int const piece = int(at / length);
				if (!padding.empty() && padding.back().first == piece)
					padding.back().second += int(n);
				else
					padding.push_back({piece, int(n)});
				at += n;
				left -= n;
			}
		}
	}

	// The first and the last piece of a file. False when it has none.
	static bool span(lt::file_storage const &fs, int file, int &from, int &to)
	{
		lt::file_index_t const i(file);
		std::int64_t const size = fs.file_size(i);
		if (size == 0 || fs.pad_file_at(i))
			return false;
		from = static_cast<int>(fs.map_file(i, 0, 0).piece);
		to = static_cast<int>(fs.map_file(i, size - 1, 1).piece);
		return true;
	}

	static void mark(lt::file_storage const &fs, int file, Bits &bits)
	{
		int from, to;
		if (span(fs, file, from, to))
			for (int p = from; p <= to; ++p)
				bits.set(p);
	}

	static bool whole(lt::file_storage const &fs, int file, Bits const &have)
	{
		int from, to;
		if (span(fs, file, from, to))
			for (int p = from; p <= to; ++p)
				if (!have.get(p))
					return false;
		return true;
	}

	// The bytes of the pieces that are in both, without padding.
	std::int64_t bytes(Bits const &a, Bits const &b) const
	{
		if (a.size != pieces || b.size != pieces || pieces == 0)
			return 0;
		std::int64_t n = 0;
		for (size_t i = 0; i < a.bytes.size(); ++i)
			n += __builtin_popcount(unsigned(a.bytes[i] & b.bytes[i]));
		n *= length;
		if (a.get(pieces - 1) && b.get(pieces - 1))
			n -= length - last;
		for (auto const &p : padding)
			if (a.get(p.first) && b.get(p.first))
				n -= p.second;
		return n;
	}
};

// --- settings ---

struct Settings
{
	int from = 0, to = 0;
	bool dht = false, lsd = false, pex = false, upnp = false, encrypt = false, low = false;
	int connections = 0, down = 0, up = 0;
	std::string peer_id, user_agent, dht_nodes;

	bool proxy = false, socks5 = false;
	std::string host, user, password;
	int port = 0;
	bool hostnames = false, peers = false, trackers = false, force = false;

	Settings() = default;
	explicit Settings(json const &o)
	{
		static constexpr std::int64_t most_rate = 0x7fffffff;
		Fields const f(o, {"listen_from", "listen_to", "dht", "lsd", "pex", "upnp", "encrypt", "connections", "down", "up", "peer_id",
			"user_agent", "memory", "proxy", "dht_nodes"});
		from = int(f.number("listen_from", 1, 65535));
		to = int(f.number("listen_to", from, 65535));
		dht = f.flag("dht");
		lsd = f.flag("lsd");
		pex = f.flag("pex");
		upnp = f.flag("upnp");
		encrypt = f.flag("encrypt");
		connections = int(f.number("connections", 1, 65535));
		down = int(f.number("down", 0, most_rate));
		up = int(f.number("up", 0, most_rate));
		peer_id = f.text("peer_id", 20);
		user_agent = f.text("user_agent", 256);
		std::string const memory = f.text("memory", 16);
		if (memory != "low" && memory != "normal")
			throw Wrong{"memory"};
		low = memory == "low";
		if (f.any("dht_nodes").is_null())
			dht_nodes = "dht.libtorrent.org:25401,router.bittorrent.com:6881,router.utorrent.com:6881,dht.transmissionbt.com:6881,router.bitcomet.com:6881";
		else
			for (std::string const &n : f.texts("dht_nodes", 100))
				dht_nodes += (dht_nodes.empty() ? "" : ",") + n;
		if (f.any("proxy").is_null())
			return;
		proxy = true;
		try
		{
			Fields const p(f.any("proxy"), {"type", "host", "port", "user", "password", "hostnames", "peers", "trackers", "force"});
			std::string const type = p.text("type", 16);
			if (type != "http" && type != "socks5")
				throw Wrong{"type"};
			socks5 = type == "socks5";
			host = p.text("host", 255);
			force = p.flag("force");
			if (host.empty() && !force)
				throw Wrong{"host"};
			port = int(p.number("port", host.empty() ? 0 : 1, 65535));
			user = p.text("user", 1024);
			password = p.text("password", 1024);
			hostnames = p.flag("hostnames");
			peers = p.flag("peers");
			trackers = p.flag("trackers");
		}
		catch (Wrong const &)
		{
			throw Wrong{"proxy"};
		}
	}

	// Trackers go through a proxy that cannot carry UDP.
	bool no_udp() const { return proxy && !socks5 && !host.empty() && (trackers || force); }
	bool dht_on() const { return dht && !(proxy && force); }
};

// How many descriptors libtorrent may use for connections: the folder of each
// torrent takes one as well.
static int most_connections()
{
	struct rlimit l;
	if (::getrlimit(RLIMIT_NOFILE, &l) != 0 || l.rlim_cur == RLIM_INFINITY)
		return 65535;
	return int(std::min<rlim_t>(l.rlim_cur / 2, 65535));
}

static lt::settings_pack pack_from(Settings const &s, Tuning const &tune)
{
	lt::settings_pack p;
	std::string const port = std::to_string(s.from);
	p.set_str(lt::settings_pack::listen_interfaces, "0.0.0.0:" + port + ",[::]:" + port);
	p.set_int(lt::settings_pack::max_retry_port_bind, s.to - s.from);
	bool lsd = s.lsd, upnp = s.upnp;
	bool utp = true, incoming = true, outgoing = true;
	if (!s.proxy)
	{
		p.set_int(lt::settings_pack::proxy_type, lt::settings_pack::none);
	}
	else
	{
		std::string host = s.host, user = s.user, password = s.password;
		int proxy_port = s.port;
		bool socks5 = s.socks5, peers = s.peers, trackers = s.trackers;
		if (host.empty())
		{
			// No proxy to use while nothing may go direct: every
			// connection goes to a port where nothing listens
			socks5 = true;
			host = "127.0.0.1";
			proxy_port = 1;
			user.clear();
			password.clear();
			peers = trackers = true;
		}
		p.set_int(lt::settings_pack::proxy_type, socks5 ? (user.empty() ? lt::settings_pack::socks5 : lt::settings_pack::socks5_pw)
			: (user.empty() ? lt::settings_pack::http : lt::settings_pack::http_pw));
		p.set_str(lt::settings_pack::proxy_hostname, host);
		p.set_int(lt::settings_pack::proxy_port, proxy_port);
		p.set_str(lt::settings_pack::proxy_username, user);
		p.set_str(lt::settings_pack::proxy_password, password);
		p.set_bool(lt::settings_pack::proxy_hostnames, s.hostnames);
		if (!s.socks5)
			utp = false; // an HTTP proxy cannot carry UDP
		if (s.force)
		{
			// Never connect directly: no incoming peers, no port mapping,
			// no local discovery, no UDP that might bypass the proxy.
			// Trackers and web seeds go through the proxy; peers only when
			// the proxy carries them (an HTTP proxy is only offered for
			// trackers), otherwise there are none
			incoming = false;
			upnp = false;
			lsd = false;
			utp = false;
			if (!peers || !socks5)
				outgoing = false;
			peers = trackers = true;
		}
		p.set_bool(lt::settings_pack::proxy_peer_connections, peers);
		p.set_bool(lt::settings_pack::proxy_tracker_connections, trackers);
	}
	p.set_bool(lt::settings_pack::enable_dht, s.dht_on());
	p.set_bool(lt::settings_pack::enable_lsd, lsd);
	p.set_bool(lt::settings_pack::enable_upnp, upnp);
	p.set_bool(lt::settings_pack::enable_natpmp, upnp);
	p.set_bool(lt::settings_pack::enable_outgoing_utp, utp);
	p.set_bool(lt::settings_pack::enable_incoming_utp, utp && incoming);
	p.set_bool(lt::settings_pack::enable_incoming_tcp, incoming);
	p.set_bool(lt::settings_pack::enable_outgoing_tcp, outgoing);
	p.set_bool(lt::settings_pack::incoming_starts_queued_torrents, false);
	int const encryption = s.encrypt ? lt::settings_pack::pe_forced : lt::settings_pack::pe_enabled;
	p.set_int(lt::settings_pack::out_enc_policy, encryption);
	p.set_int(lt::settings_pack::in_enc_policy, encryption);
	p.set_int(lt::settings_pack::connections_limit, std::min(s.connections, most_connections()));
	p.set_int(lt::settings_pack::download_rate_limit, s.down);
	p.set_int(lt::settings_pack::upload_rate_limit, s.up);
	p.set_str(lt::settings_pack::peer_fingerprint, s.peer_id);
	p.set_str(lt::settings_pack::user_agent, s.user_agent);
	p.set_str(lt::settings_pack::dht_bootstrap_nodes, s.dht_nodes);
	// Trackers added to a torrent (by hand, the public list, another
	// link) are announced to together, not one after the other
	p.set_bool(lt::settings_pack::announce_to_all_tiers, true);
	p.set_bool(lt::settings_pack::announce_to_all_trackers, true);
	// dcd does the queueing
	p.set_int(lt::settings_pack::active_downloads, -1);
	p.set_int(lt::settings_pack::active_seeds, -1);
	p.set_int(lt::settings_pack::active_limit, -1);
	p.set_int(lt::settings_pack::active_checking, 2);
	// Not the category storage: of the flushes only those that were asked for
	// are then answered, so the answers can be counted (see Fence)
	p.set_int(lt::settings_pack::alert_mask, lt::alert_category::status | lt::alert_category::error);
	p.set_int(lt::settings_pack::alert_queue_size, 10000);
	// The default (peer_proportional) caps TCP peers at a multiple of
	// their share whenever some uTP peers are downloading too, which
	// slows the ramp-up; uTP backs off by itself when TCP fills the line
	p.set_int(lt::settings_pack::mixed_mode_algorithm, lt::settings_pack::prefer_tcp);
	p.set_int(lt::settings_pack::hashing_threads, tune.hashing_threads);
	p.set_int(lt::settings_pack::max_queued_disk_bytes, tune.max_queued_disk_bytes);
	p.set_int(lt::settings_pack::checking_mem_usage, tune.checking_mem_usage);
	if (s.low)
		apply_low_memory(p, tune);
	else
		restore_memory_defaults(p);
	return p;
}

// --- a torrent ---

// A tracker of a torrent, whether libtorrent has it or not.
struct Tracker
{
	std::string url;
	int tier = 0;
	bool theirs = false; // given by somebody who has to be guarded, to a torrent that is not

	bool operator==(Tracker const &o) const { return url == o.url && tier == o.tier && theirs == o.theirs; }
};

struct Seed
{
	std::string url;
	bool http = false; // a BEP 17 seed (httpseeds), else a BEP 19 one (url-list)
};

struct Goal
{
	bool none = false; // it does not seed at all
	double ratio = 0;
	std::int64_t minutes = 0; // 0: this one does not end it, as with ratio

	Goal() = default;
	explicit Goal(json const &v)
	{
		if (v.is_string() && v.get_ref<std::string const &>() == "none")
		{
			none = true;
			return;
		}
		Fields const f(v, {"ratio", "minutes"});
		ratio = double(f.number("ratio", 0, max_number)) / 1e6;
		minutes = f.number("minutes", 0, 0x7fffffff);
	}

	bool any() const { return none || ratio > 0 || minutes > 0; }
};

struct Error
{
	std::string text, operation;
	int number = 0; // errno, 0: not one of the system
	int file = -1;  // by dcd's number
	char const *access = nullptr;
	bool stopped = false;

	json to_json() const
	{
		return json{{"text", short_text(text, 512)}, {"operation", short_text(operation, 32)}, {"errno", number},
			{"file", file < 0 ? json() : json(file)}, {"access", access ? json(access) : json()}, {"stopped", stopped}};
	}
};

// Why resume data is written, the strongest reason first.
enum class Need
{
	anyway,   // something of dc-bt's own changed, or the last write failed
	modified, // when anything changed, the counters included
	changed,  // when more than the counters changed
};

// What shows that all that libtorrent was given to write before is written: a
// flush runs after it and is answered. The answers have no number, so they are
// counted. libtorrent throws some away when its queue is full; from then on so
// many more flushes are asked for that one of the new ones answers for sure.
struct Fence
{
	int due = 0;  // answers that may still come
	int lost = 0; // of those, how many may never
	int wait = 0; // after so many more, one was of the last flush asked for
};

enum class Stage
{
	read,    // it was read, and dcd says next what to do with it
	probe,   // only its metadata is looked for
	known,   // which is there
	torrent, // libtorrent has it
	leaving, // as far as dcd is concerned it is gone
};

struct Torrent
{
	Torrent() = default;
	Torrent(Torrent const &) = delete;
	Torrent &operator=(Torrent const &) = delete;
	~Torrent()
	{
		std::lock_guard<std::mutex> l(found_mu);
		found_reg.erase(found.get());
	}

	std::int64_t id = 0;
	std::string name; // the info hash dcd gave with it; its state file is called that
	Stage stage = Stage::read;

	// As it was read
	std::shared_ptr<lt::torrent_info> file;
	std::unique_ptr<lt::add_torrent_params> link, foreign; // foreign: resume data of another program

	lt::torrent_handle h;
	std::shared_ptr<lt::torrent_info const> ti; // when the metadata is there
	Numbers numbers;
	Layout layout;
	std::shared_ptr<Fd> folder;
	std::string path;               // where that is, as text
	std::shared_ptr<Found> found;   // see FoundPlugin; the userdata of the torrent
	std::vector<std::int64_t> also; // probes that wait for its metadata

	bool run = false; // what dcd wants
	bool guard = false;
	Goal goal;
	bool goal_reached = false;
	std::vector<Tracker> trackers; // all of them, those it may not ask included
	bool told_long = false, told_many = false; // the log says that some are left out
	std::set<std::string> asked;   // those libtorrent has
	std::set<std::string> left;    // those that hear that it stopped (see leave)
	std::vector<Seed> held;        // web seeds libtorrent does not have (yet)

	// What dcd wants of each file, by its number, and what libtorrent was told,
	// by its own. They differ for a file that is complete and no longer wanted:
	// libtorrent would open it for writing when it is wanted again
	std::vector<std::uint8_t> want;
	std::vector<lt::download_priority_t> priorities;
	Bits wanted; // pieces

	// What is in the files. A piece counts when it was written, a file is
	// complete when nothing will be written to it any more
	Bits have, complete;
	bool settled = false;  // everything that is wanted is there, and nothing waits to be written
	bool wrote = false;    // there may have been something to write since it last was
	bool doubtful = false; // a write failed after libtorrent thought it had everything: it has to be checked
	unsigned trouble = 0;  // how often something went wrong
	unsigned turns = 0;    // and how often its state changed
	Fence fence;
	unsigned fence_trouble = 0;
	Bits fence_have; // the pieces that were in the files when it was asked for

	std::unique_ptr<Error> failed; // the last thing that could not be written

	// Its state, and what of it is on the disk
	bool loading = false;    // libtorrent has not looked at the pieces its state names: saved now, they would be lost
	bool keep_state = true;  // while it is leaving
	bool closing = false;    // and libtorrent was told so
	bool closed = false;     // and has done it
	bool saving = false, again = false, unsaved = false, flush_first = false;
	Need need = Need::changed, again_need = Need::changed;
	int have_saved = 0; // pieces
	std::int64_t up_saved = 0, down_saved = 0;
	long long seeding_saved = 0;

	// What dcd knows of it
	bool dirty = false;          // something may be different
	bool touched = false;        // because of a message: it is in the next changes in any case
	bool again_whole = false;    // tell_all: also what it knows already
	lt::torrent_status status;
	std::string sent;
	Bits sent_have, sent_complete;

	// The pieces of files libtorrent was told not to want go to a file of its own
	bool partial() const
	{
		for (size_t i = 0; i < priorities.size(); ++i)
			if (priorities[i] == lt::dont_download && !ti->files().pad_file_at(lt::file_index_t(int(i))))
				return true;
		return false;
	}
	bool has_goal() const { return stage == Stage::torrent && !goal_reached && goal.any(); }
	bool in_session() const { return h.is_valid() && (stage == Stage::torrent || stage == Stage::leaving); }

	void has_metadata(std::shared_ptr<lt::torrent_info const> info)
	{
		ti = std::move(info);
		numbers = Numbers(*ti);
		layout = Layout(*ti);
	}
};

static bool is_finished(lt::torrent_status const &s)
{
	return s.state == lt::torrent_status::finished || s.state == lt::torrent_status::seeding;
}

static bool is_checking(lt::torrent_status const &s)
{
	return s.state == lt::torrent_status::checking_files || s.state == lt::torrent_status::checking_resume_data;
}

static bool has_all(lt::torrent_status const &s) { return s.state == lt::torrent_status::seeding || s.is_seeding; }

static char const *state_name(Torrent const &t, lt::torrent_status const &s, bool whole)
{
	if (!t.ti)
		return "metadata";
	if (is_checking(s))
		return "checking";
	// libtorrent says it before the last blocks are in the files, and before it
	// got to more files that were chosen
	if (!is_finished(s) || !whole)
		return "downloading";
	return s.state == lt::torrent_status::seeding ? "seeding" : "finished";
}

static bool of_the_system(lt::error_code const &ec)
{
	return ec.category() == lt::system_category() || ec.category() == lt::generic_category();
}

struct Engine
{
	std::string throw_on; // for tests: handling an alert of this name fails

	messages::reader in{0, most_message};
	messages::writer out{0, most_message};
	bool greeted = false, link_closed = false, more_in = false, quitting = false;
	int status = 0; // what dc-bt ends with
	std::int64_t heard = 0; // messages of dcd that were worked off

	Fd state, authorities;
	std::unique_ptr<lt::session> ses;
	Settings settings;
	Hardware const hardware = detect_hardware();
	Tuning const tune = tuning_for(hardware);

	std::map<std::int64_t, Torrent> torrents;
	std::map<lt::torrent_handle, Torrent *> by_handle;
	std::map<std::string, std::int64_t> names; // of all libtorrent has, or has not closed yet
	std::int64_t last_id = 0;

	Own own;                         // the NAS's addresses, for the guard
	bool own_failed = false;         // they could not be read the last time
	std::vector<lt::address> exempt; // the tracker proxy's addresses (see guard_filter)
	bool filter_set = false;         // the guard filter is in the session
	std::vector<lt::address> external; // our external addresses, as libtorrent learnt them
	clk::time_point dht_next;        // next check for DHT nodes
	int dht_tries = 0;               // bootstrap retries in a row
	bool dht_asked = false;          // waiting for session_stats_alert
	bool dht_up = false;             // DHT had nodes at the last check

	// The tracker proxy's addresses, looked up away from the loop
	std::string proxy_host;
	std::vector<lt::address> proxy_addrs;
	bool proxy_asked = false;
	clk::time_point proxy_at;

	// --- what dcd hears ---

	void post(std::string const &text)
	{
		if (!out.put(text))
		{
			dlog("a message of %zu bytes is too long for dcd", text.size());
			::_exit(1);
		}
	}

	static std::string dump(json const &j) { return j.dump(-1, ' ', false, json::error_handler_t::replace); }

	void say(char const *kind, json body)
	{
		json m = json::object();
		m[kind] = std::move(body);
		post(dump(m));
	}

	void answer(char const *kind, std::int64_t id, json result) { say(kind, json{{"id", id}, {"result", std::move(result)}}); }

	// --- the torrents ---

	Torrent *still(std::int64_t id)
	{
		auto it = torrents.find(id);
		return it != torrents.end() ? &it->second : nullptr;
	}

	Torrent *of(lt::torrent_handle const &h)
	{
		auto it = by_handle.find(h);
		return it != by_handle.end() ? it->second : nullptr;
	}

	// There is news of it for dcd.
	void change(Torrent &t)
	{
		t.dirty = true;
		any_dirty = true;
	}

	// The same because of what dcd said.
	void touch(Torrent &t)
	{
		change(t);
		t.touched = true;
	}
	bool any_dirty = false;

	Torrent *other(lt::info_hash_t const &ih, Torrent const &t)
	{
		for (std::string const &n : names_of(ih))
		{
			auto it = names.find(n);
			if (it != names.end() && it->second != t.id)
				return still(it->second);
		}
		return nullptr;
	}

	void take_names(Torrent const &t, lt::info_hash_t const &ih)
	{
		for (std::string const &n : names_of(ih))
			names.emplace(n, t.id);
	}

	// forget: its number has ended.
	void forget(Torrent &t)
	{
		for (auto it = names.begin(); it != names.end();)
			it = it->second == t.id ? names.erase(it) : std::next(it);
		by_handle.erase(t.h);
		under_way.erase(t.id);
		torrents.erase(std::int64_t(t.id));
	}

	// tick sets how often libtorrent's thread wakes up by itself: twice a second,
	// or once while there is no torrent. Not less often: a new interval only
	// counts from the next time on, and until then the first torrent shows no
	// rates. They are measured once a second anyway.
	bool ticking = true;
	void tick(bool on)
	{
		if (on == ticking)
			return;
		ticking = on;
		static int const usual = lt::default_settings().get_int(lt::settings_pack::tick_interval);
		lt::settings_pack p;
		p.set_int(lt::settings_pack::tick_interval, on ? usual : 1000);
		ses->apply_settings(std::move(p));
	}

	// start gives a torrent to libtorrent. What it may not ask is taken out
	// before: libtorrent may announce from the moment it has it.
	void start(Torrent &t, lt::add_torrent_params p, lt::error_code &ec)
	{
		tick(true);
		t.found = std::make_shared<Found>();
		{
			std::lock_guard<std::mutex> l(found_mu);
			found_reg[t.found.get()] = t.found;
		}
		p.userdata = lt::client_data_t(t.found.get());
		p.flags |= lt::torrent_flags::duplicate_is_error;
		if (t.guard)
			p.flags |= lt::torrent_flags::apply_ip_filter;
		choose(t, p);
		take_names(t, p.ti ? p.ti->info_hashes() : p.info_hashes);
		t.h = ses->add_torrent(std::move(p), ec);
		if (ec)
			return;
		by_handle[t.h] = &t;
		std::vector<Seed> const held_now = t.held;
		for (auto const &s : held_now)
			look_up(t, s);
	}

	// --- trackers and web seeds ---
	//
	// dc-bt keeps the lists itself and gives libtorrent only what a torrent
	// may ask: a guarded one no tracker on the NAS itself, and none by UDP
	// when they go through an HTTP proxy, which cannot carry it (libtorrent
	// would look the name up here and then send nothing). So both can be
	// changed back: nothing is lost by what is held back.

	bool no_udp = false; // trackers go through a proxy that cannot carry UDP

	bool forbidden(Torrent const &t, Tracker const &k) const { return (t.guard || k.theirs) && forbidden_url(k.url, own); }
	bool unusable(Tracker const &k) const { return no_udp && is_udp(k.url); }

	// The trackers a torrent has as far as dcd is concerned.
	std::vector<Tracker> visible(Torrent const &t) const
	{
		std::vector<Tracker> out;
		for (auto const &k : t.trackers)
			if (!forbidden(t, k))
				out.push_back(k);
		return out;
	}

	// has_room_for: a torrent can come with an address of many MiB, or with a
	// million of them. The first has to fit into a message, and dcd keeps them
	// all. What is left out is not worth more than a line in the log.
	static bool has_room_for(Torrent &t, std::string const &url)
	{
		if (url.empty())
			return false;
		if (url.size() > longest_url)
		{
			if (!t.told_long)
				dlog("%s: a tracker is left out: its address is too long", t.name.c_str());
			t.told_long = true;
			return false;
		}
		if (t.trackers.size() >= most_trackers)
		{
			if (!t.told_many)
				dlog("%s: more trackers than %zu: the others are left out", t.name.c_str(), most_trackers);
			t.told_many = true;
			return false;
		}
		return true;
	}

	// add_tracker puts one into the list, by tier; within one the order they
	// came in. One that is there already belongs to whoever may ask it.
	static void add_tracker(Torrent &t, std::set<std::string> &have, Tracker k)
	{
		if (have.count(k.url))
		{
			if (!k.theirs)
				for (auto &x : t.trackers)
					if (x.url == k.url)
						x.theirs = false;
			return;
		}
		if (!has_room_for(t, k.url))
			return;
		have.insert(k.url);
		auto at = std::upper_bound(t.trackers.begin(), t.trackers.end(), k.tier, [](int tier, Tracker const &x) { return tier < x.tier; });
		t.trackers.insert(at, std::move(k));
	}

	static std::set<std::string> urls_of(Torrent const &t)
	{
		std::set<std::string> have;
		for (auto const &x : t.trackers)
			have.insert(x.url);
		return have;
	}

	static lt::announce_entry entry_of(Tracker const &k)
	{
		lt::announce_entry e(k.url);
		e.tier = std::uint8_t(std::max(0, std::min(255, k.tier)));
		return e;
	}

	// choose takes the trackers and web seeds out of what a torrent is
	// started with and puts back those it may ask.
	void choose(Torrent &t, lt::add_torrent_params &p)
	{
		std::set<std::string> have;
		std::vector<Tracker> all;
		if (p.ti && !(p.flags & lt::torrent_flags::override_trackers))
			for (auto const &a : p.ti->trackers())
				all.push_back({a.url, a.tier, false});
		int tier = 0;
		for (size_t i = 0; i < p.trackers.size(); ++i)
		{
			if (i < p.tracker_tiers.size())
				tier = p.tracker_tiers[i];
			all.push_back({p.trackers[i], tier, false});
		}
		t.trackers.clear();
		std::stable_sort(all.begin(), all.end(), [](Tracker const &a, Tracker const &b) { return a.tier < b.tier; });
		for (auto &k : all)
			if (!have.count(k.url) && has_room_for(t, k.url))
			{
				have.insert(k.url);
				t.trackers.push_back(std::move(k));
			}
		p.flags |= lt::torrent_flags::override_trackers;
		p.trackers.clear();
		p.tracker_tiers.clear();
		t.asked.clear();
		for (auto const &k : t.trackers)
			if (!forbidden(t, k) && !unusable(k))
			{
				p.trackers.push_back(k.url);
				p.tracker_tiers.push_back(k.tier);
				t.asked.insert(k.url);
			}

		t.held.clear();
		if (!t.guard)
			return;
		std::vector<Seed> seeds;
		if (p.ti && !(p.flags & lt::torrent_flags::override_web_seeds))
			for (auto const &w : p.ti->web_seeds())
				seeds.push_back({w.url, w.type == lt::web_seed_entry::http_seed});
		for (auto const &u : p.url_seeds)
			seeds.push_back({u, false});
		for (auto const &u : p.http_seeds)
			seeds.push_back({u, true});
		p.flags |= lt::torrent_flags::override_web_seeds;
		p.url_seeds.clear();
		p.http_seeds.clear();
		size_t const all_seeds = seeds.size();
		seeds.erase(std::remove_if(seeds.begin(), seeds.end(), [](Seed const &s) { return s.url.size() > longest_url; }), seeds.end());
		if (seeds.size() > most_seeds)
			seeds.resize(most_seeds);
		if (seeds.size() < all_seeds)
			dlog("%s: %zu of its %zu web seeds are used: the others are too many or too long", t.name.c_str(), seeds.size(), all_seeds);
		for (auto &s : seeds)
			if (may_ask(s))
				(s.http ? p.http_seeds : p.url_seeds).push_back(s.url);
			else
				t.held.push_back(std::move(s));
		// libtorrent asks the nodes a torrent names without looking at the filter
		p.dht_nodes.clear();
		if (p.ti)
			p.ti->_internal_drain();
	}

	// may_ask: a web seed a guarded torrent may have without another look: it
	// names its address, and that is not the NAS's.
	bool may_ask(Seed const &s) const
	{
		std::string host = host_of(s.url);
		lt::address a;
		return host.empty() || (literal_address(host, a) && !forbidden_addr(a, own));
	}

	// ask_trackers brings libtorrent's list in line with ours.
	void ask_trackers(Torrent &t)
	{
		std::set<std::string> next;
		std::vector<Tracker> list;
		for (auto const &k : t.trackers)
			if (!forbidden(t, k) && !unusable(k))
			{
				next.insert(k.url);
				list.push_back(k);
			}
		if (std::includes(next.begin(), next.end(), t.asked.begin(), t.asked.end()))
		{
			// Those it has keep what they know of their announces
			for (auto const &k : list)
				if (!t.asked.count(k.url))
					t.h.add_tracker(entry_of(k));
		}
		else
		{
			std::vector<lt::announce_entry> entries;
			for (auto const &k : list)
				entries.push_back(entry_of(k));
			t.h.replace_trackers(entries);
		}
		t.asked = std::move(next);
	}

	// look_up finds out where the web seed of a guarded torrent leads. The IP
	// filter sees where a connection goes, but not what a proxy connects to,
	// and it lets the tracker proxy through at any port.
	void look_up(Torrent &t, Seed const &s)
	{
		std::string host = host_of(s.url);
		lt::address a;
		if (!own.known || host.empty() || literal_address(host, a) || forbidden_url(s.url, own))
			return;
		std::int64_t id = t.id;
		lookups.ask(host, [this, id, s](bool found, std::vector<lt::address> const &addrs) {
			Torrent *t = still(id);
			if (!t || !t->guard || !t->h.is_valid())
				return;
			auto at = std::find_if(t->held.begin(), t->held.end(), [&](Seed const &x) { return x.url == s.url && x.http == s.http; });
			Own deny = own;
			deny.all.insert(deny.all.end(), exempt.begin(), exempt.end());
			if (found && std::any_of(addrs.begin(), addrs.end(), [&](lt::address const &a) { return forbidden_addr(a, deny) || forbidden_addr(plain(a), deny); }))
			{
				if (at == t->held.end())
				{
					take_seed(t->h, s);
					t->held.push_back(s);
				}
				dlog("%s: web seed removed: its name leads to the NAS", t->name.c_str());
				return;
			}
			if (at == t->held.end())
				return;
			t->held.erase(at);
			give_seed(*t, s);
		});
	}

	static void take_seed(lt::torrent_handle const &h, Seed const &s)
	{
		if (s.http)
			h.remove_http_seed(s.url);
		else
			h.remove_url_seed(s.url);
	}

	static void give_seed(Torrent const &t, Seed const &s)
	{
		if (s.http)
			t.h.add_http_seed(s.url);
		else
			t.h.add_url_seed(s.url);
	}

	static std::vector<Seed> seeds_of(lt::torrent_handle const &h)
	{
		std::vector<Seed> out;
		for (auto const &u : h.url_seeds())
			out.push_back({u, false});
		for (auto const &u : h.http_seeds())
			out.push_back({u, true});
		return out;
	}

	// guard turns the guard of a running torrent on or off. Its web seeds
	// come back when it is off, or once it is known where they lead.
	void set_guard(Torrent &t, bool on)
	{
		t.guard = on;
		if (on)
		{
			t.h.set_flags(lt::torrent_flags::apply_ip_filter);
			ask_trackers(t);
			for (auto const &s : seeds_of(t.h))
				if (!may_ask(s))
				{
					take_seed(t.h, s);
					if (t.held.size() < most_seeds)
						t.held.push_back(s);
				}
			std::vector<Seed> held_now = t.held;
			for (auto const &s : held_now)
				look_up(t, s);
			return;
		}
		t.h.unset_flags(lt::torrent_flags::apply_ip_filter);
		ask_trackers(t);
		for (auto const &s : t.held)
			give_seed(t, s);
		t.held.clear();
	}

	// guard_again: the NAS's own addresses changed, or the proxy's. What was held
	// back because of the ones before may be asked now.
	void guard_again()
	{
		for (auto &kv : by_handle)
		{
			Torrent &t = *kv.second;
			if (!t.guard && std::none_of(t.trackers.begin(), t.trackers.end(), [](Tracker const &k) { return k.theirs; }))
				continue;
			ask_trackers(t);
			if (!t.guard)
				continue;
			std::vector<Seed> held;
			held.swap(t.held);
			for (auto const &s : seeds_of(t.h))
				if (forbidden_url(s.url, own))
				{
					take_seed(t.h, s);
					t.held.push_back(s);
				}
				else
					look_up(t, s);
			for (auto const &s : held)
				if (may_ask(s))
					give_seed(t, s);
				else
				{
					t.held.push_back(s);
					look_up(t, s);
				}
		}
	}

	// exempt_host is the HTTP proxy trackers go through: libtorrent checks
	// its address against the filter. Other proxies are not checked (SOCKS5
	// connections are checked by their target, or the proxy resolves it).
	std::string exempt_host() const
	{
		return settings.proxy && !settings.socks5 && settings.trackers ? settings.host : std::string();
	}

	void resolve_proxy(bool force)
	{
		std::string host = exempt_host();
		lt::address a;
		if (host.empty() || literal_address(host, a))
		{
			proxy_host = host;
			proxy_addrs.clear();
			if (!host.empty())
				proxy_addrs.push_back(a);
			return;
		}
		if (proxy_asked || (!force && proxy_host == host && clk::now() - proxy_at < std::chrono::minutes(10)))
			return;
		proxy_asked = true;
		proxy_at = clk::now();
		lookups.ask(host, [this, host](bool, std::vector<lt::address> const &found) {
			proxy_asked = false;
			proxy_host = host;
			if (host == exempt_host())
				proxy_addrs = found;
			update_guard(false);
		}, true);
	}

	// set_self tells the plugin which addresses are ours, and takes them out
	// of the counts: trackers may hand our external address back before
	// libtorrent learnt it.
	void set_self()
	{
		std::vector<lt::address> all;
		for (auto const &a : own.all)
			all.push_back(plain(a));
		for (auto const &a : external)
			all.push_back(plain(a));
		{
			std::lock_guard<std::mutex> l(self_mu);
			self_addrs = all;
		}
		for (auto &kv : by_handle)
		{
			Found &f = *kv.second->found;
			std::lock_guard<std::mutex> l(f.mu);
			for (auto *set : {&f.all, &f.dht})
				for (auto it = set->begin(); it != set->end();)
				{
					if (is_self(*it))
						it = set->erase(it);
					else
						++it;
				}
		}
	}

	// update_guard puts the guard filter into the session when the NAS's
	// addresses or the tracker proxy's changed.
	void update_guard(bool force)
	{
		last_guard = clk::now();
		resolve_proxy(force);
		Own now;
		int const e = own_addresses(now.all);
		now.known = e == 0;
		if (e != 0)
		{
			// Those it had are a better guess than none
			now = own;
			if (!own_failed)
				dlog("cannot read the addresses of the NAS: %s%s", strerror(e), own.known ? "" : "; torrents with the guard connect to nobody until it can");
		}
		own_failed = e != 0;
		if (!force && filter_set && now == own && proxy_addrs == exempt)
			return;
		own = now;
		exempt = proxy_addrs;
		set_self();
		filter_set = true;
		ses->set_ip_filter(guard_filter(own, exempt));
		guard_again();
	}

	// --- when it is written ---

	// Those a fence was asked for since the last turn, and those that got it.
	std::set<std::int64_t> to_fence, fenced;

	void ask_fence(Torrent &t) { to_fence.insert(t.id); }

	// give_fences runs after the alerts: it looks at the torrents, and what it
	// finds has to be newer than they are.
	void give_fences()
	{
		std::set<std::int64_t> ids;
		ids.swap(to_fence);
		for (std::int64_t id : ids)
		{
			Torrent *t = still(id);
			if (!t || !t->in_session() || t->closing)
				continue;
			if (t->fence.wait > 0)
			{
				to_fence.insert(id); // it shows nothing about what came after it
				continue;
			}
			look(*t);
			t->fence_have = t->have;
			t->fence_trouble = t->trouble;
			t->fence.wait = t->fence.due + 1;
			for (int i = 0; i <= t->fence.lost; ++i)
			{
				++t->fence.due;
				t->h.flush_cache();
			}
		}
	}

	void flushed(Torrent &t)
	{
		Fence &f = t.fence;
		f.due = std::max(0, f.due - 1);
		f.lost = std::min(f.lost, f.due);
		if (f.wait > 0 && --f.wait == 0)
			fenced.insert(t.id);
	}

	// Some answers may never come.
	void lost_flushes(Torrent &t)
	{
		t.fence.lost = t.fence.due;
		if (t.fence.wait == 0)
			return;
		t.fence.wait = 0;
		ask_fence(t);
	}

	void after_fences()
	{
		std::set<std::int64_t> ids;
		ids.swap(fenced);
		for (std::int64_t id : ids)
		{
			Torrent *t = still(id);
			if (!t || !t->in_session() || t->closing || to_fence.count(id))
				continue;
			settle(*t);
			if (!t->flush_first)
				continue;
			t->flush_first = false;
			if (t->doubtful)
				end_save(*t);
			else
				ask_resume(*t);
		}
	}

	// look asks libtorrent about one torrent, now.
	lt::torrent_status const &look(Torrent &t)
	{
		using h = lt::torrent_handle;
		t.status = t.h.status(h::query_pieces | h::query_distributed_copies);
		see(t, false);
		return t.status;
	}

	// see works out which pieces are in the files. libtorrent says that it has a
	// piece when its hash was right, but its blocks may still wait to be
	// written. As long as it keeps a list of the pieces under way, that shows
	// which. With the last piece it throws the list away: what is new then
	// counts after a fence.
	void see(Torrent &t, bool written)
	{
		if (!t.ti)
			return;
		lt::torrent_status const &s = t.status;
		Bits next(s.pieces);
		if (next.size != t.layout.pieces)
			next = Bits(t.layout.pieces);
		Bits fresh = next;
		fresh.take(t.have);
		if (fresh.any() && !written)
			handle_alerts(); // whether it was written to is known from them
		if (fresh.any() && !written && t.wrote && !t.settled)
		{
			unsigned const trouble = t.trouble, turns = t.turns;
			std::vector<lt::partial_piece_info> under;
			bool const unknown = has_all(s);
			if (!unknown)
				under = t.h.get_download_queue();
			// What went wrong before that answer is in the alerts by now
			handle_alerts();
			if (unknown || t.trouble != trouble || t.turns != turns)
			{
				next.take(fresh);
				change(t);
			}
			else
				for (auto const &p : under)
					if (fresh.get(static_cast<int>(p.piece_index)))
						next.clear(static_cast<int>(p.piece_index));
		}
		Bits gone = t.have;
		gone.take(next);
		t.have = std::move(next);
		if (!gone.any())
			return;
		t.settled = false;
		for (int n = 0; n < t.numbers.count; ++n)
			if (t.complete.get(n) && !Layout::whole(t.ti->files(), t.numbers.to_lt(n), t.have))
				t.complete.clear(n);
	}

	bool whole(Torrent const &t) const { return t.layout.bytes(t.have, t.wanted) == t.layout.bytes(t.wanted, t.wanted); }

	// settle: a fence was passed. When nothing that is wanted is missing, all of
	// it is in the files now, and libtorrent will not write to them again.
	void settle(Torrent &t)
	{
		if (!t.ti || t.settled || t.doubtful)
			return;
		look(t);
		handle_alerts(); // those from before that answer
		if (!is_finished(t.status) || t.status.errc)
			return;
		change(t); // looked at again when this fails
		if (t.trouble != t.fence_trouble)
			return;
		if (has_all(t.status))
			see(t, true);
		lt::file_storage const &fs = t.ti->files();
		Bits next = t.complete;
		for (int n = 0; n < t.numbers.count; ++n)
		{
			int const i = t.numbers.to_lt(n);
			if (t.priorities[size_t(i)] == lt::dont_download || fs.pad_file_at(lt::file_index_t(i)))
				continue;
			if (!Layout::whole(fs, i, t.have))
				return;
			next.set(n);
		}
		t.complete = std::move(next);
		t.settled = true;
		save(t, t.wrote ? Need::anyway : Need::changed);
		t.wrote = false;
		seeds_due = clk::now();
	}

	// --- which files ---

	// priorities_for is what libtorrent is told. A file that is complete stays
	// wanted there: it may be the user's by now, and libtorrent would open it for
	// writing, and set its size, when it is chosen again.
	static std::vector<lt::download_priority_t> priorities_for(Torrent const &t, std::vector<lt::download_priority_t> const &before, Bits const &have)
	{
		lt::file_storage const &fs = t.ti->files();
		std::vector<lt::download_priority_t> out(size_t(fs.num_files()), lt::dont_download);
		for (int n = 0; n < t.numbers.count; ++n)
		{
			int const i = t.numbers.to_lt(n);
			if (fs.pad_file_at(lt::file_index_t(i)))
				continue;
			lt::download_priority_t p(t.want[size_t(n)]);
			if (p == lt::dont_download && Layout::whole(fs, i, have))
				p = before[size_t(i)];
			out[size_t(i)] = p;
		}
		return out;
	}

	// Priorities as libtorrent keeps them: missing ones are the ordinary one.
	static std::vector<lt::download_priority_t> all_of(std::vector<lt::download_priority_t> some, lt::file_storage const &fs)
	{
		some.resize(size_t(fs.num_files()), lt::default_priority);
		for (lt::file_index_t i : fs.file_range())
			if (fs.pad_file_at(i))
				some[size_t(static_cast<int>(i))] = lt::dont_download;
		return some;
	}

	// choose_files brings libtorrent's choice in line with dcd's.
	bool choose_files(Torrent &t)
	{
		std::vector<lt::download_priority_t> next = priorities_for(t, t.priorities, t.have);
		if (next == t.priorities)
			return false;
		t.priorities = std::move(next);
		t.settled = false;
		t.h.prioritize_files(t.priorities);
		// Those of which nothing is missing are in their own files only after
		// this, and until then libtorrent may say that it has finished
		ask_fence(t);
		return true;
	}

	static bool want_of(json const &v, Torrent const &t, std::vector<std::uint8_t> &out)
	{
		if (!v.is_string())
			return false;
		std::string const &s = v.get_ref<std::string const &>();
		if (s == "all")
		{
			out.assign(size_t(t.numbers.count), 4);
			return true;
		}
		if (!t.ti || s.size() != size_t(t.numbers.count))
			return false;
		out.clear();
		bool any = false;
		for (size_t n = 0; n < s.size(); ++n)
		{
			if (s[n] < '0' || s[n] > '7')
				return false;
			out.push_back(std::uint8_t(s[n] - '0'));
			any = any || (s[n] != '0' && !t.ti->files().pad_file_at(lt::file_index_t(t.numbers.to_lt(int(n)))));
		}
		return any;
	}

	static void mark_wanted(Torrent &t)
	{
		t.wanted = Bits(t.layout.pieces);
		for (int n = 0; n < t.numbers.count; ++n)
			if (t.want[size_t(n)] != 0)
				Layout::mark(t.ti->files(), t.numbers.to_lt(n), t.wanted);
	}

	// --- what is saved ---

	// Only so many torrents are saved at a time: their resume data waits in
	// memory, and libtorrent's queue of alerts has an end.
	static constexpr size_t saves_at_once = 64;
	std::deque<std::int64_t> to_save;
	std::set<std::int64_t> under_way; // asked for or being written

	static std::string state_file(std::string const &name) { return name + ".resume"; }

	void save(Torrent &t, Need need)
	{
		// What it says about its pieces is wrong until it was checked
		if (!t.in_session() || t.closing || t.doubtful)
			return;
		if (t.loading)
		{
			t.unsaved = true;
			return;
		}
		if (t.saving)
		{
			t.again_need = t.again ? std::min(t.again_need, need) : need;
			t.again = true;
			return;
		}
		t.saving = true;
		t.need = need;
		to_save.push_back(t.id);
		save_more();
	}

	void save_more()
	{
		while (under_way.size() < saves_at_once && !to_save.empty())
		{
			Torrent *t = still(to_save.front());
			to_save.pop_front();
			if (!t || !t->saving || t->closing || !t->h.is_valid())
				continue;
			under_way.insert(t->id);
			// What libtorrent put into its own file for the pieces of unwanted
			// files can only be found again once it wrote its list of them
			if (t->ti && t->partial() && (t->need == Need::anyway || t->h.need_save_resume_data(condition(t->need))))
			{
				t->flush_first = true;
				ask_fence(*t);
			}
			else
				ask_resume(*t);
		}
	}

	static lt::resume_data_flags_t condition(Need n)
	{
		using h = lt::torrent_handle;
		return n == Need::anyway ? lt::resume_data_flags_t{} : n == Need::modified ? h::only_if_modified
			: h::if_download_progress | h::if_config_changed | h::if_state_changed | h::if_metadata_changed;
	}

	void ask_resume(Torrent &t) { t.h.save_resume_data(lt::torrent_handle::save_info_dict | condition(t.need)); }

	// Metadata that was refused is not saved, nor what came of it: the next
	// dc-bt would begin with it.
	static void without_metadata(lt::add_torrent_params &p)
	{
		p.ti.reset();
		p.have_pieces.clear();
		p.verified_pieces.clear();
		p.unfinished_pieces.clear();
		p.merkle_trees.clear();
		p.merkle_tree_mask.clear();
		p.verified_leaf_hashes.clear();
		p.file_priorities.clear();
		p.piece_priorities.clear();
		p.renamed_files.clear();
	}

	void on_resume(Torrent &t, lt::add_torrent_params &&params)
	{
		if (!under_way.count(t.id) || t.flush_first)
			return;
		if (t.doubtful || (t.stage == Stage::leaving && !t.keep_state))
		{
			end_save(t);
			return;
		}
		if (!t.ti)
			without_metadata(params);
		int const pieces = params.have_pieces.size();
		if (t.wrote && !t.settled && pieces > 0 && params.have_pieces.all_set())
		{
			// Everything is there, libtorrent says. That may be too early
			t.need = Need::anyway;
			t.flush_first = true;
			ask_fence(t);
			return;
		}
		auto p = std::make_shared<lt::add_torrent_params>(std::move(params));
		bool left_out = false;
		if (t.ti && t.partial() && t.wrote && !t.settled)
			for (int i = 0; i < pieces; ++i)
				if (p->have_pieces.get_bit(lt::piece_index_t(i)) && !t.fence_have.get(i))
				{
					// Came after the list of libtorrent's own file was written
					p->have_pieces.clear_bit(lt::piece_index_t(i));
					left_out = true;
				}
		p->userdata = lt::client_data_t();
		p->save_path = t.path;
		// All of its trackers and web seeds, not only those libtorrent has
		p->trackers.clear();
		p->tracker_tiers.clear();
		for (auto const &k : t.trackers)
		{
			p->trackers.push_back(k.url);
			p->tracker_tiers.push_back(k.tier);
		}
		for (auto const &s : t.held)
		{
			auto &list = s.http ? p->http_seeds : p->url_seeds;
			if (std::find(list.begin(), list.end(), s.url) == list.end())
				list.push_back(s.url);
		}
		int const have = p->have_pieces.count();
		t.up_saved = p->total_uploaded;
		t.down_saved = p->total_downloaded;
		t.seeding_saved = p->finished_time;
		Writer::Job j;
		j.name = state_file(t.name);
		if (have > t.have_saved || !p->unfinished_pieces.empty())
			j.data = t.folder;
		j.resume = std::move(p);
		std::int64_t const id = t.id;
		j.done = [this, id, have, left_out](bool ok) {
			Torrent *t = still(id);
			if (!t)
				return;
			if (ok)
				t->have_saved = have;
			t->unsaved = !ok || left_out; // tried again with the next round
			end_save(*t);
		};
		writer.put(std::move(j));
	}

	void end_save(Torrent &t)
	{
		under_way.erase(t.id);
		t.saving = false;
		t.flush_first = false;
		if (t.again && !t.doubtful)
		{
			t.again = false;
			save(t, t.again_need);
		}
		else if (t.stage == Stage::leaving)
			close(t);
		save_more();
	}

	int session_writes = 0;
	clk::time_point last_session = clk::now(), last_save = clk::now();

	// The nodes of the DHT, for the next start. Without any the ones saved
	// before are better.
	void save_session()
	{
		last_session = clk::now();
		if (!settings.dht_on() || !dht_up)
			return;
		std::vector<char> b = lt::write_session_params_buf(ses->session_state(lt::session_handle::save_dht_state), lt::session_handle::save_dht_state);
		Writer::Job j;
		j.name = "session.state";
		j.content.assign(b.begin(), b.end());
		++session_writes;
		j.done = [this](bool) { --session_writes; };
		writer.put(std::move(j));
	}

	// save_changes saves what changed. That a torrent has seeded a while
	// longer is only written now and then: idle ones do not keep the disk
	// from sleeping.
	void save_changes()
	{
		std::vector<lt::torrent_status> all = ses->get_torrent_status([](lt::torrent_status const &) { return true; }, lt::status_flags_t{});
		for (auto const &s : all)
		{
			Torrent *t = of(s.handle);
			if (!t || t->stage != Stage::torrent)
				continue;
			long long seeded = (long long)s.finished_duration.count() - t->seeding_saved;
			bool counts = s.all_time_upload != t->up_saved || s.all_time_download != t->down_saved ||
				(t->has_goal() && t->goal.minutes > 0 && seeded >= 30 * 60) || seeded >= 24 * 3600;
			save(*t, counts || t->unsaved ? Need::anyway : Need::changed);
		}
		if (clk::now() - last_session > std::chrono::hours(6))
			save_session();
	}

	// --- the first messages ---

	std::string peer_id; // what the session began with, as pex
	bool pex = false;
	int seat_count = 0;  // folders of torrents that are open

	void hello(json const &body)
	{
		Fd folder(take()), ca(take());
		if (greeted)
			broken("hello again");
		// The number comes first: with another one nothing else can be judged
		auto p = body.is_object() ? body.find("protocol") : body.end();
		if (!body.is_object() || p == body.end() || !p->is_number_unsigned())
			broken("hello without a protocol");
		say("hello", json{{"protocol", protocol}, {"version", DCBT_VERSION}, {"libtorrent", LIBTORRENT_VERSION},
			{"ssl", short_text(OpenSSL_version(OPENSSL_VERSION), 64)}});
		if (*p != protocol)
		{
			dlog("dcd speaks another protocol");
			end_after(1);
		}
		Fields(body, {"protocol"});
		struct stat st;
		if (::fstat(folder.fd, &st) != 0 || !S_ISDIR(st.st_mode))
			broken("the state folder is none");
		state = std::move(folder);
		authorities = std::move(ca);
		// Read before anything makes a context: libtorrent makes one per torrent
		// that has its own, and takes the file OpenSSL has as its default
		setenv(X509_get_default_cert_file_env(), ("/proc/self/fd/" + std::to_string(authorities.fd)).c_str(), 1);
		writer.folder = state.fd;
		clean_state();
		greeted = true;
	}

	// end_after ends dc-bt once dcd has what waits to be sent, or a second later.
	[[noreturn]] void end_after(int code)
	{
		auto const until = clk::now() + std::chrono::seconds(1);
		while (out.waits() && clk::now() < until)
		{
			struct pollfd fd = {0, POLLOUT, 0};
			::poll(&fd, 1, 100);
			out.flush();
		}
		::_exit(code);
	}

	// What an earlier dc-bt was writing when it ended.
	void clean_state()
	{
		int const fd = ::openat(state.fd, ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
		DIR *d = fd >= 0 ? ::fdopendir(fd) : nullptr;
		if (!d)
		{
			dlog("cannot read the state folder: %s", strerror(errno));
			if (fd >= 0)
				::close(fd);
			return;
		}
		std::vector<std::string> old;
		while (struct dirent *e = ::readdir(d))
		{
			std::string n = e->d_name;
			if (n.size() > 4 && n.compare(n.size() - 4, 4, ".tmp") == 0)
				old.push_back(std::move(n));
		}
		::closedir(d);
		for (std::string const &n : old)
			::unlinkat(state.fd, n.c_str(), 0);
	}

	int read_state(std::string const &file, std::vector<char> &out) const
	{
		Fd fd(::openat(state.fd, file.c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC));
		return fd.ok() ? read_fd(fd.fd, size_t(64) << 20, out) : errno;
	}

	void on_settings(json const &body)
	{
		Settings next;
		try
		{
			next = Settings(body);
		}
		catch (Wrong const &w)
		{
			say("settings", json{{"result", {{"field", w.field}}}});
			return;
		}
		if (!ses)
			start_session(next);
		// Both only count from the start of a session
		else if (next.pex != pex || next.peer_id != peer_id)
		{
			say("settings", json{{"result", "restart"}});
			return;
		}
		else
			change_settings(next);
		say("settings", json{{"result", "done"}});
	}

	void start_session(Settings const &s)
	{
		settings = s;
		pex = s.pex;
		peer_id = s.peer_id;
		no_udp = s.no_udp();
		lt::session_params sp;
		std::vector<char> st;
		if (read_state("session.state", st) == 0 && !st.empty())
		{
			try
			{
				sp = lt::read_session_params(st, lt::session_handle::save_dht_state);
			}
			catch (...)
			{
				sp = lt::session_params();
			}
		}
		sp.settings = pack_from(s, tune);
		// The extensions are added below: peer exchange only when it is on
		sp.extensions.clear();
		ses.reset(new lt::session(std::move(sp)));
		ses->add_extension(&lt::create_ut_metadata_plugin);
		ses->add_extension(&lt::create_smart_ban_plugin);
		ses->add_extension(std::make_shared<FoundSession>());
		if (pex)
			ses->add_extension(&lt::create_ut_pex_plugin);
		ses->set_alert_notify(wake);
		update_guard(true);
		dht_next = clk::now() + std::chrono::minutes(2);
		dlog("ready (libtorrent %s), tuned for %d cores and %lld MiB: %d hashing threads, %d KiB to write, memory profile %s", LIBTORRENT_VERSION,
			hardware.cores, hardware.ram_mb, tune.hashing_threads, tune.max_queued_disk_bytes / 1024, s.low ? "low" : "normal");
	}

	void change_settings(Settings const &s)
	{
		bool const was_low = settings.low, had_udp = !no_udp;
		settings = s;
		no_udp = s.no_udp();
		// No tracker may be asked in a way the settings before or after do
		// not allow, so what is taken away goes first
		if (no_udp && had_udp)
			for (auto &kv : by_handle)
				ask_trackers(*kv.second);
		ses->apply_settings(pack_from(s, tune));
		if (!no_udp && !had_udp)
			for (auto &kv : by_handle)
				ask_trackers(*kv.second);
		if (s.low != was_low)
			dlog("memory profile: %s", s.low ? "low" : "normal");
		if (!s.dht_on())
			dht_up = false;
		update_guard(false);
	}

	// --- reading a torrent ---

	// The number of a new one. What else is wrong with it is the end of this
	// torrent, and of nothing else.
	std::int64_t new_id(json const &body)
	{
		auto at = body.is_object() ? body.find("id") : body.end();
		if (!body.is_object() || at == body.end() || !at->is_number_unsigned() || at->get<std::uint64_t>() > std::uint64_t(max_number))
			broken("a torrent without a number");
		std::int64_t const id = at->get<std::int64_t>();
		if (id <= last_id)
			broken("a number that is not new");
		last_id = id;
		return id;
	}

	void on_read_file(json const &body)
	{
		Fd fd(take());
		std::int64_t const id = new_id(body);
		read_it(id, [&](Torrent &t) {
			t.name = infohash_of(Fields(body, {"id", "infohash"}));
			std::vector<char> b;
			int const e = read_fd(fd.fd, size_t(64) << 20, b);
			if (e != 0)
				throw std::runtime_error(strerror(e));
			fd.reset();
			lt::error_code ec;
			auto ti = std::make_shared<lt::torrent_info>(lt::span<char const>(b.data(), long(b.size())), ec, lt::from_span);
			if (ec)
				throw std::runtime_error(ec.message());
			too_long(*ti);
			t.file = ti;
			return ti->info_hashes();
		});
	}

	void on_read_link(json const &body)
	{
		std::int64_t const id = new_id(body);
		read_it(id, [&](Torrent &t) {
			Fields const f(body, {"id", "infohash", "magnet"});
			t.name = infohash_of(f);
			lt::error_code ec;
			t.link.reset(new lt::add_torrent_params);
			lt::parse_magnet_uri(f.text("magnet", most_message), *t.link, ec);
			if (ec)
				throw std::runtime_error(ec.message());
			return t.link->info_hashes;
		});
	}

	static std::string infohash_of(Fields const &f)
	{
		std::string const &s = f.text("infohash", 40);
		if (!is_infohash(s))
			throw Wrong{"infohash"};
		return s;
	}

	// too_long refuses a torrent with a path that is longer than the system opens.
	// With top the first part of each is called that.
	static void too_long(lt::torrent_info const &ti, std::string const &top = "")
	{
		lt::file_storage const &fs = ti.files();
		for (lt::file_index_t i : fs.file_range())
		{
			std::string const p = fs.file_path(i);
			size_t const replaced = top.empty() ? 0 : std::min(p.find('/'), p.size());
			if (top.size() + p.size() - replaced > longest_path)
				throw std::runtime_error("a path is too long");
		}
	}

	void read_it(std::int64_t id, std::function<lt::info_hash_t(Torrent &)> const &read)
	{
		Torrent &t = torrents[id];
		t.id = id;
		json result;
		try
		{
			lt::info_hash_t const ih = read(t);
			// A link or a file can be written so that dcd reads another info
			// hash out of it. No other than the one it means is ever started
			if (is_name(ih, t.name))
			{
				answer("read", id, t.file ? json{{"torrent", summary(*t.file, Numbers(*t.file))}} : json("magnet"));
				return;
			}
			std::vector<std::string> const all = names_of(ih);
			result = json{{"other", all.empty() ? std::string(40, '0') : all.front()}};
		}
		catch (Wrong const &w)
		{
			result = json{{"field", w.field}};
		}
		catch (std::exception const &e)
		{
			result = json{{"unreadable", short_text(e.what(), 512)}};
		}
		torrents.erase(id);
		answer("read", id, std::move(result));
	}

	static json summary(lt::torrent_info const &ti, Numbers const &n)
	{
		std::int64_t size = 0;
		for (int i = 0; i < n.count; ++i)
			size += ti.files().file_size(lt::file_index_t(n.to_lt(i)));
		return json{{"files", n.count}, {"size", size}, {"pieces", ti.num_pieces()}, {"piece_length", ti.piece_length()}, {"private", ti.priv()}};
	}

	// The torrent a message is about. Null when its number has ended: the
	// message and that crossed.
	Torrent *named(std::int64_t id)
	{
		if (id > last_id)
			broken("a number that was never given");
		Torrent *t = still(id);
		return t && t->stage != Stage::leaving ? t : nullptr;
	}

	Torrent *named(json const &body)
	{
		auto at = body.is_object() ? body.find("id") : body.end();
		if (!body.is_object() || at == body.end() || !at->is_number_unsigned() || at->get<std::uint64_t>() > std::uint64_t(max_number))
			broken("a message without a number");
		return named(at->get<std::int64_t>());
	}

	// Resume data of another program.
	void on_resume_data(json const &body)
	{
		Fd fd(take());
		Torrent *t = named(body);
		Fields(body, {"id"});
		if (!t)
			return;
		if (t->stage != Stage::read || t->foreign)
			broken("resume_data at the wrong time");
		std::vector<char> b;
		int const e = read_fd(fd.fd, size_t(64) << 20, b);
		std::unique_ptr<lt::add_torrent_params> p(new lt::add_torrent_params);
		std::string why = e != 0 ? strerror(e) : "";
		if (e == 0)
			why = read_params(b, *t, *p);
		if (why.empty())
			t->foreign = std::move(p);
		else
			dlog("%s: the resume data is of no use: %s", t->name.c_str(), why.c_str());
	}

	// read_params reads resume data of t. It returns why it is of no use.
	static std::string read_params(std::vector<char> const &b, Torrent const &t, lt::add_torrent_params &out)
	{
		lt::error_code ec;
		out = lt::read_resume_data(b, ec);
		if (ec)
			return ec.message();
		lt::info_hash_t const want = t.file ? t.file->info_hashes() : t.link->info_hashes;
		bool const same = (want.has_v1() && out.info_hashes.v1 == want.v1) || (want.has_v2() && out.info_hashes.v2 == want.v2) ||
			(t.file && !out.info_hashes.has_v1() && !out.info_hashes.has_v2());
		if (!same)
			return "it is of another torrent";
		if (out.ti && !is_name(out.ti->info_hashes(), t.name))
			out.ti.reset();
		// Whatever another program counted, it can be added to and said
		auto const sane = [](std::int64_t n) { return std::max<std::int64_t>(0, std::min(n, max_number / 2)); };
		out.total_uploaded = sane(out.total_uploaded);
		out.total_downloaded = sane(out.total_downloaded);
		out.last_seen_complete = std::max<std::time_t>(0, std::min(out.last_seen_complete, std::time(nullptr)));
		return "";
	}

	// --- adding ---

	void on_add(json const &body)
	{
		auto folder = std::make_shared<Fd>(take());
		Torrent *t = named(body);
		if (!t)
			return;
		if (!ses || t->stage != Stage::read)
			broken("add at the wrong time");
		json result;
		try
		{
			result = add(*t, body, std::move(folder));
		}
		catch (Wrong const &w)
		{
			result = json{{"field", w.field}};
		}
		catch (std::exception const &e)
		{
			result = json{{"engine", short_text(e.what(), 512)}};
		}
		bool const good = result.contains("resumed");
		std::int64_t const id = t->id;
		std::vector<std::int64_t> const also = t->also;
		if (!good)
		{
			if (t->folder)
				--seat_count;
			if (t->h.is_valid())
				ses->remove_torrent(t->h);
			forget(*t);
		}
		answer("added", id, std::move(result));
		if (!good)
		{
			for (std::int64_t p : also) // what they wait for does not come
				if (Torrent *probe = still(p))
					removed(*probe);
			return;
		}
		touch(*t);
		if (t->link && t->ti)
			say_metadata(*t);
		if (t->ti)
			tell_probes(*t);
		t->file.reset();
		t->link.reset();
		t->foreign.reset();
	}

	// How many folders fit beside the connections, and what else is open.
	static int seats()
	{
		struct rlimit l;
		if (::getrlimit(RLIMIT_NOFILE, &l) != 0 || l.rlim_cur == RLIM_INFINITY)
			return 0x7fffffff;
		int const limit = int(std::min<rlim_t>(l.rlim_cur, 0x7fffffff));
		return limit - most_connections() - std::min(1000, limit / 8);
	}

	json add(Torrent &t, json const &body, std::shared_ptr<Fd> folder)
	{
		static constexpr std::int64_t most_rate = 0x7fffffff;
		Fields const f(body, {"id", "resume", "top", "files", "trackers", "guard", "sequential", "down", "up", "peers", "goal", "path"});
		std::string const resume = f.text("resume", 16);
		if (resume != "saved" && resume != "check")
			throw Wrong{"resume"};
		std::string top;
		if (!f.any("top").is_null())
		{
			top = f.text("top", 240);
			if (!plain_name(top))
				throw Wrong{"top"};
		}
		std::vector<std::string> const more = f.texts("trackers");
		bool const guard = f.flag("guard"), sequential = f.flag("sequential");
		int const down = int(f.number("down", 0, most_rate)), up = int(f.number("up", 0, most_rate)), peers = int(f.number("peers", 0, 65535));
		t.goal = goal_of(f);
		t.path = f.text("path", 4096);
		struct stat st;
		if (::fstat(folder->fd, &st) != 0)
			return json{{"folder", errno}};
		if (!S_ISDIR(st.st_mode))
			return json{{"folder", ENOTDIR}};
		if (::faccessat(folder->fd, ".", R_OK | W_OK | X_OK, 0) != 0)
			return json{{"folder", errno}};
		if (seat_count >= seats())
			return json{{"folder", EMFILE}};
		lt::info_hash_t const hashes = t.file ? t.file->info_hashes() : t.link->info_hashes;
		Torrent *o = other(hashes, t);
		if (o && o->stage != Stage::probe)
			return json{{"same", o->id}};

		// What it goes on with: its own state, else that of another program
		lt::add_torrent_params p;
		bool resumed = false, own_state = false;
		std::vector<char> b;
		int const e = forgetting.count(t.name) ? ENOENT : read_state(state_file(t.name), b);
		if (e == 0)
		{
			std::string const why = read_params(b, t, p);
			resumed = own_state = why.empty();
			if (!resumed)
				dlog("%s: its state is of no use: %s", t.name.c_str(), why.c_str());
		}
		else if (e != ENOENT)
			dlog("%s: its state cannot be read: %s", t.name.c_str(), strerror(e));
		std::vector<char>().swap(b);
		if (!resumed && t.foreign)
		{
			p = std::move(*t.foreign);
			resumed = true;
		}
		if (!resumed)
			p = t.link ? *t.link : lt::add_torrent_params();
		if (t.file)
			p.ti = std::make_shared<lt::torrent_info>(*t.file);
		Bits had(p.have_pieces);
		if (resume == "check")
		{
			// How much it seeded stays, what is there is looked at anew
			resumed = false;
			p.have_pieces.clear();
			p.verified_pieces.clear();
			p.unfinished_pieces.clear();
		}
		if (!top.empty() && !p.ti)
			throw Wrong{"top"};

		// A state can have metadata that nobody has looked at
		if (p.ti && (!t.file || !top.empty()))
			too_long(*p.ti, top);

		// Names in the resume data do not count: only the torrent and top do
		p.renamed_files.clear();
		if (!top.empty())
			for (auto &kv : renames(p.ti->files(), top))
				p.renamed_files[kv.first] = kv.second;
		if (p.ti)
		{
			t.numbers = Numbers(*p.ti);
			t.ti = p.ti; // want_of looks at the list
		}
		if (!want_of(f.any("files"), t, t.want))
			throw Wrong{"files"};
		std::string const saved_path = p.save_path;
		std::vector<std::string> const saved_trackers = p.trackers;

		if (o)
			take_over(*o, t);
		t.folder = std::move(folder);
		++seat_count;
		p.save_path = "/proc/self/fd/" + std::to_string(t.folder->fd);
		p.flags &= lt::torrent_flags::override_trackers | lt::torrent_flags::override_web_seeds;
		p.flags |= lt::torrent_flags::update_subscribe | lt::torrent_flags::paused;
		if (sequential)
			p.flags |= lt::torrent_flags::sequential_download;
		p.tracker_tiers.resize(p.trackers.size(), p.tracker_tiers.empty() ? 0 : p.tracker_tiers.back());
		for (auto const &u : more)
		{
			p.trackers.push_back(u);
			p.tracker_tiers.push_back(0);
		}
		p.download_limit = down > 0 ? down : -1;
		p.upload_limit = up > 0 ? up : -1;
		p.max_connections = peers > 0 ? peers : -1;
		t.guard = guard;
		std::int64_t const uploaded = p.total_uploaded;
		std::vector<lt::download_priority_t> next;
		if (p.ti)
		{
			// It begins with the choice its state was made with: what the pieces
			// of unwanted files are in depends on that
			lt::file_storage const &fs = p.ti->files();
			if (had.size != p.ti->num_pieces())
				had = Bits(p.ti->num_pieces());
			bool const anew = !own_state && !resumed;
			t.priorities = anew ? std::vector<lt::download_priority_t>(size_t(fs.num_files()), lt::dont_download) : all_of(p.file_priorities, fs);
			next = priorities_for(t, t.priorities, had);
			if (anew)
				t.priorities = next;
			p.file_priorities = t.priorities;
			if (p.file_priorities == all_of({}, fs))
				p.file_priorities.clear();
			t.have_saved = own_state && resumed ? had.count() : 0;
		}
		else
		{
			p.file_priorities.clear();
			p.piece_priorities.clear();
		}
		t.up_saved = p.total_uploaded;
		t.down_saved = p.total_downloaded;
		t.seeding_saved = p.finished_time;

		t.loading = resumed && p.ti;
		lt::error_code ec;
		start(t, std::move(p), ec);
		if (ec)
			return json{{"engine", short_text(ec.message(), 512)}};
		t.stage = Stage::torrent;
		if (auto ti = t.h.torrent_file())
			know(t, std::move(ti));
		else
			t.ti.reset();
		bool changed = !resumed || !own_state || saved_path != t.path;
		if (!next.empty() && next != t.priorities)
		{
			t.priorities = std::move(next);
			t.h.prioritize_files(t.priorities);
			ask_fence(t);
			changed = true;
		}
		std::set<std::string> const before(saved_trackers.begin(), saved_trackers.end());
		for (auto const &k : t.trackers)
			changed = changed || !before.count(k.url);
		if (changed)
			save(t, Need::anyway);
		return json{{"resumed", resumed}, {"uploaded", uploaded}};
	}

	static Goal goal_of(Fields const &f)
	{
		try
		{
			return Goal(f.any("goal"));
		}
		catch (Wrong const &)
		{
			throw Wrong{"goal"};
		}
	}

	// know: the list of files is there.
	static void know(Torrent &t, std::shared_ptr<lt::torrent_info const> ti)
	{
		t.has_metadata(std::move(ti));
		t.have = Bits(t.layout.pieces);
		t.complete = Bits(t.numbers.count);
		if (t.want.size() != size_t(t.numbers.count))
			t.want.assign(size_t(t.numbers.count), 4);
		if (t.priorities.size() != size_t(t.ti->num_files()))
			t.priorities = all_of({}, t.ti->files());
		mark_wanted(t);
	}

	void say_metadata(Torrent const &t) { say("metadata", json{{"id", t.id}, {"torrent", summary(*t.ti, t.numbers)}}); }

	// take_over: libtorrent keeps a torrent only once. Whoever looked for its
	// metadata only gets it from the torrent now.
	void take_over(Torrent &probe, Torrent &t)
	{
		end_probe(probe);
		t.also = std::move(probe.also);
		probe.also.clear();
		t.also.push_back(probe.id);
	}

	// end_probe takes it out of libtorrent.
	void end_probe(Torrent &t)
	{
		for (auto it = names.begin(); it != names.end();)
			it = it->second == t.id ? names.erase(it) : std::next(it);
		if (!t.h.is_valid())
			return;
		by_handle.erase(t.h);
		ses->remove_torrent(t.h);
		t.h = lt::torrent_handle();
	}

	// A probe gets its metadata.
	void found(Torrent &probe, std::shared_ptr<lt::torrent_info const> ti)
	{
		probe.has_metadata(std::move(ti));
		probe.stage = Stage::known;
		say_metadata(probe);
	}

	// tell_probes: the metadata of t is there.
	void tell_probes(Torrent &t)
	{
		std::vector<std::int64_t> also;
		also.swap(t.also);
		for (std::int64_t id : also)
			if (Torrent *p = still(id))
				if (p->stage == Stage::probe)
					found(*p, t.ti);
	}

	void on_probe(json const &body)
	{
		Torrent *t = named(body);
		if (!t)
			return;
		if (!ses || t->stage != Stage::read || !t->link)
			broken("probe at the wrong time");
		std::int64_t const id = t->id;
		json result;
		try
		{
			t->guard = Fields(body, {"id", "guard"}).flag("guard");
			if (Torrent *o = other(t->link->info_hashes, *t))
				result = json{{"same", o->id}};
			else
			{
				lt::add_torrent_params p = std::move(*t->link);
				p.save_path = "/dev/null/none"; // nothing can be made there
				p.flags = lt::torrent_flags::update_subscribe | lt::torrent_flags::upload_mode | lt::torrent_flags::default_dont_download;
				lt::error_code ec;
				start(*t, std::move(p), ec);
				if (ec)
					result = json{{"engine", short_text(ec.message(), 512)}};
			}
		}
		catch (Wrong const &w)
		{
			result = json{{"field", w.field}};
		}
		catch (std::exception const &e)
		{
			result = json{{"engine", short_text(e.what(), 512)}};
		}
		if (result.is_null())
		{
			t->stage = Stage::probe;
			t->link.reset();
			result = json{{"resumed", false}, {"uploaded", 0}};
		}
		else
			forget(*t);
		answer("added", id, std::move(result));
	}

	// --- leaving ---

	std::multiset<std::string> forgetting; // states that are being deleted

	void on_remove(json const &body)
	{
		Torrent *t = named(body);
		bool const keep = Fields(body, {"id", "keep_state"}).flag("keep_state");
		if (!t)
			return;
		if (t->stage != Stage::torrent)
		{
			// Nothing is written for it, and the state is somebody else's
			if (t->stage == Stage::probe)
				end_probe(*t);
			removed(*t);
			return;
		}
		for (std::int64_t id : t->also)
			if (Torrent *p = still(id))
				if (p->stage == Stage::probe)
					removed(*p);
		t->also.clear();
		t->stage = Stage::leaving;
		t->keep_state = keep;
		if (!keep || t->doubtful || t->loading)
		{
			close(*t);
			return;
		}
		t->h.pause();
		save(*t, Need::anyway);
	}

	void removed(Torrent &t)
	{
		std::int64_t const id = t.id;
		if (t.folder)
			--seat_count;
		t.folder.reset();
		forget(t);
		say("removed", json{{"id", id}});
	}

	// close has libtorrent give up its files; closed comes when it has.
	void close(Torrent &t)
	{
		if (t.closing)
			return;
		t.closing = true;
		if (t.h.is_valid())
			ses->remove_torrent(t.h);
		else
			closed(t);
	}

	void closed(Torrent &t)
	{
		if (!t.closing || t.closed)
			return;
		t.closed = true;
		Writer::Job j;
		if (!t.keep_state)
		{
			j.name = state_file(t.name);
			j.remove = true;
		}
		// What the writer had to do for it comes before this, so nobody else
		// has its folder open when it is done
		std::int64_t const id = t.id;
		j.done = [this, id](bool) {
			if (Torrent *t = still(id))
				removed(*t);
		};
		writer.put(std::move(j));
	}

	// The state of a torrent that is not here.
	void on_forget(json const &body)
	{
		std::string const name = infohash_of(Fields(body, {"infohash"}));
		for (auto const &kv : torrents)
			if (kv.second.name == name && (kv.second.stage == Stage::torrent || kv.second.stage == Stage::leaving))
				broken("forget for a torrent that is here");
		struct stat st;
		bool const there = ::fstatat(state.fd, state_file(name).c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0;
		forgetting.insert(name);
		Writer::Job j;
		j.name = state_file(name);
		j.remove = true;
		j.done = [this, name, there](bool ok) {
			auto at = forgetting.find(name);
			if (at != forgetting.end())
				forgetting.erase(at);
			say("forgotten", json{{"infohash", name}, {"result", !ok ? "failed" : there ? "deleted" : "none"}});
		};
		writer.put(std::move(j));
	}

	// --- changing a torrent ---

	// The torrent a message changes; null when it is gone already.
	Torrent *changed(json const &body)
	{
		Torrent *t = named(body);
		if (t && t->stage != Stage::torrent)
			broken("a change of a torrent that was not added");
		if (t)
			touch(*t);
		return t;
	}

	void on_set_running(json const &body)
	{
		Torrent *t = changed(body);
		bool const on = Fields(body, {"id", "on"}).flag("on");
		if (!t)
			return;
		t->run = on;
		if (!on)
		{
			leave(*t);
			t->h.pause(lt::torrent_handle::graceful_pause);
			return;
		}
		t->failed.reset();
		if (!t->ti && t->h.torrent_file())
		{
			// Its metadata was refused. The reason may be gone, else it stays so
			on_metadata(*t);
			if (!t->ti)
				return;
		}
		if (t->doubtful)
		{
			// It believes in pieces that never got to the disk
			t->doubtful = t->wrote = t->settled = false;
			leave(*t);
			t->h.force_recheck();
			save(*t, Need::anyway);
		}
		t->h.clear_error();
		t->h.unset_flags(lt::torrent_flags::auto_managed | lt::torrent_flags::upload_mode);
		t->h.resume();
		seeds_due = clk::now();
	}

	void on_set_limits(json const &body)
	{
		Torrent *t = changed(body);
		Fields const f(body, {"id", "down", "up"});
		int const down = int(f.number("down", 0, 0x7fffffff)), up = int(f.number("up", 0, 0x7fffffff));
		if (!t)
			return;
		t->h.set_download_limit(down);
		t->h.set_upload_limit(up);
	}

	void on_set_files(json const &body)
	{
		Torrent *t = changed(body);
		Fields const f(body, {"id", "files"});
		if (!t)
			return;
		if (!t->ti)
			broken("set_files before the metadata");
		if (!want_of(f.any("files"), *t, t->want))
			throw Wrong{"files"};
		mark_wanted(*t);
		t->goal_reached = false;
		if (choose_files(*t))
			save(*t, Need::anyway);
	}

	void on_set_sequential(json const &body)
	{
		Torrent *t = changed(body);
		bool const on = Fields(body, {"id", "on"}).flag("on");
		if (t && on)
			t->h.set_flags(lt::torrent_flags::sequential_download);
		else if (t)
			t->h.unset_flags(lt::torrent_flags::sequential_download);
	}

	void on_set_goal(json const &body)
	{
		Torrent *t = changed(body);
		Goal goal = goal_of(Fields(body, {"id", "goal"}));
		if (!t)
			return;
		t->goal = goal;
		t->goal_reached = false;
		seeds_due = clk::now();
	}

	void on_set_guard(json const &body)
	{
		Torrent *t = changed(body);
		bool const on = Fields(body, {"id", "on"}).flag("on");
		if (t && t->guard != on)
			set_guard(*t, on);
	}

	void on_set_path(json const &body)
	{
		Torrent *t = changed(body);
		std::string const path = Fields(body, {"id", "path"}).text("path", 4096);
		if (!t || t->path == path)
			return;
		t->path = path;
		save(*t, Need::anyway);
	}

	void on_set_trackers(json const &body)
	{
		Torrent *t = changed(body);
		Fields const f(body, {"id", "replace", "trackers", "guarded_trackers"});
		bool const replace = f.flag("replace");
		std::vector<std::string> const urls = f.texts("trackers"), guarded = f.texts("guarded_trackers");
		if (!t)
			return;
		std::vector<Tracker> const before = t->trackers;
		std::set<std::string> const asked = t->asked;
		if (replace)
			t->trackers.clear();
		std::set<std::string> have = urls_of(*t);
		// One that is there belongs to those it is named with now
		auto is_theirs = [&](std::vector<std::string> const &named, bool theirs) {
			std::set<std::string> const all(named.begin(), named.end());
			for (Tracker &k : t->trackers)
				if (all.count(k.url))
					k.theirs = theirs;
		};
		is_theirs(guarded, true);
		is_theirs(urls, false);
		for (size_t i = 0; i < urls.size(); ++i)
			add_tracker(*t, have, {urls[i], replace ? int(std::min<size_t>(i, 255)) : 0, false});
		for (auto const &u : guarded)
			add_tracker(*t, have, {u, 0, true});
		if (t->trackers == before)
			return;
		ask_trackers(*t);
		if (replace && !t->asked.empty())
			t->h.force_reannounce(0, -1, lt::torrent_handle::ignore_min_interval);
		else if (!std::includes(asked.begin(), asked.end(), t->asked.begin(), t->asked.end()))
			t->h.force_reannounce();
		save(*t, Need::anyway);
	}

	// Forget the peers of a torrent that has no connection and look for
	// peers again: peers that failed three times are never tried again
	// otherwise (libtorrent's max_failcount), while the torrent runs.
	void on_refresh_peers(json const &body)
	{
		Torrent *t = changed(body);
		Fields(body, {"id"});
		if (!t)
			return;
		bool const none = t->h.status(lt::status_flags_t{}).num_peers == 0;
		if (none)
		{
			t->h.clear_peers();
			if (!(t->ti && t->ti->priv()))
				t->h.force_dht_announce();
			t->h.force_reannounce(0, -1, lt::torrent_handle::ignore_min_interval);
		}
		say("refreshed", json{{"id", t->id}, {"done", none}});
	}

	// --- questions ---

	// The one a question is about. Null when it is gone: removed is the answer.
	Torrent *asked_about(json const &body) { return named(body); }

	// A list ends where the message would get too long: there is room for what is
	// around it. No single entry is anywhere near as long.
	size_t most_list = most_message - 1024;

	bool fits(std::string &list, std::string const &one) const
	{
		if (!list.empty() && list.size() + one.size() + 1 > most_list)
			return false;
		list += (list.empty() ? "" : ",") + one;
		return true;
	}

	void on_list_files(json const &body)
	{
		Torrent *t = asked_about(body);
		std::int64_t const from = Fields(body, {"id", "from"}).number("from", 0, max_number);
		if (!t)
			return;
		std::shared_ptr<lt::torrent_info const> ti = t->ti ? t->ti : std::shared_ptr<lt::torrent_info const>(t->file);
		Numbers const n = t->ti ? t->numbers : ti ? Numbers(*ti) : Numbers();
		std::vector<std::int64_t> done;
		if (t->stage == Stage::torrent && t->ti)
			t->h.file_progress(done, lt::torrent_handle::piece_granularity);
		std::string list;
		for (int k = int(std::min<std::int64_t>(from, n.count)); k < n.count; ++k)
		{
			int const i = n.to_lt(k);
			lt::file_index_t const at(i);
			lt::file_storage const &fs = ti->files();
			std::string const one = dump(json::array({k, fs.file_path(at), fs.file_size(at), size_t(i) < done.size() ? done[size_t(i)] : 0, fs.pad_file_at(at)}));
			if (!fits(list, one))
				break;
		}
		post("{\"files\":{\"id\":" + std::to_string(t->id) + ",\"from\":" + std::to_string(from) + ",\"total\":" + std::to_string(n.count) + ",\"files\":[" + list + "]}}");
	}

	void on_list_peers(json const &body)
	{
		Torrent *t = asked_about(body);
		Fields(body, {"id"});
		if (!t)
			return;
		std::vector<lt::peer_info> peers;
		if (t->h.is_valid())
			t->h.get_peer_info(peers);
		std::string list;
		int count = 0;
		for (auto const &p : peers)
			if (++count > 2000 || !fits(list, dump(json{{"ip", p.ip.address().to_string()}, {"port", p.ip.port()}, {"client", short_text(p.client, 64)},
				{"down", std::max(0, p.payload_down_speed)}, {"up", std::max(0, p.payload_up_speed)}, {"seed", bool(p.flags & lt::peer_info::seed)},
				{"progress", std::max(0, std::min(1000000, p.progress_ppm))}})))
				break;
		post("{\"peers\":{\"id\":" + std::to_string(t->id) + ",\"peers\":[" + list + "]}}");
	}

	// Every tracker of a torrent as libtorrent knows it from its announces,
	// for dcd's source health; nothing is sent to the trackers.
	void on_list_trackers(json const &body)
	{
		Torrent *t = asked_about(body);
		std::int64_t const from = Fields(body, {"id", "from"}).number("from", 0, max_number);
		if (!t)
			return;
		std::map<std::string, lt::announce_entry> known;
		if (t->h.is_valid())
			for (auto &ae : t->h.trackers())
			{
				std::string url = ae.url;
				known.emplace(std::move(url), std::move(ae));
			}
		std::vector<Tracker> const all = visible(*t);
		std::string list;
		for (size_t i = size_t(std::min<std::int64_t>(from, std::int64_t(all.size()))); i < all.size(); ++i)
		{
			Tracker const &k = all[i];
			json one;
			if (unusable(k))
				one = json{{"url", k.url}, {"tier", k.tier}, {"contacted", true}, {"fails", 1}, {"message", "an HTTP proxy cannot carry UDP trackers"},
					{"seeds", nullptr}, {"leechers", nullptr}, {"updating", false}, {"unusable", true}};
			else
			{
				auto at = known.find(k.url);
				one = source_of(at != known.end() ? at->second : entry_of(k));
			}
			if (!fits(list, dump(one)))
				break;
		}
		post("{\"trackers\":{\"id\":" + std::to_string(t->id) + ",\"from\":" + std::to_string(from) + ",\"total\":" + std::to_string(all.size()) + ",\"trackers\":[" + list + "]}}");
	}

	// source_of puts together what the endpoints of a tracker know: it has one
	// for each listen socket and info hash (v1, v2). One that answered counts
	// (fewest failures), the numbers are the largest known, and the message is
	// the failure of a failing tracker, or the warning of a working one.
	static json source_of(lt::announce_entry const &ae)
	{
		int seeds = -1, leechers = -1, fails = -1, skipfails = -1;
		bool updating = false;
		std::string warning, failure, skipped;
		for (auto const &ep : ae.endpoints)
			for (auto const &ih : ep.info_hashes)
			{
				seeds = std::max(seeds, ih.scrape_complete);
				leechers = std::max(leechers, ih.scrape_incomplete);
				updating = updating || ih.updating;
				if (ih.fails == 0 && !ih.start_sent)
					continue; // not tried yet
				if (ih.fails > 0 && ih.last_error == lt::errors::announce_skipped)
				{
					// A listen socket that cannot reach the tracker's
					// address (loopback, a bridge without a route) skips
					// the announce: that says nothing about the tracker
					if (skipfails < 0 || int(ih.fails) < skipfails)
						skipfails = int(ih.fails);
					if (skipped.empty())
						skipped = ih.last_error.message();
					continue;
				}
				if (fails < 0 || int(ih.fails) < fails)
					fails = int(ih.fails);
				if (ih.fails == 0)
				{
					if (warning.empty())
						warning = ih.message;
				}
				else if (failure.empty())
					failure = !ih.message.empty() ? ih.message : ih.last_error ? ih.last_error.message() : std::string();
			}
		if (fails < 0 && skipfails >= 0)
		{
			// No listen socket can reach it at all
			fails = skipfails;
			failure = skipped;
		}
		return json{{"url", ae.url}, {"tier", int(ae.tier)}, {"contacted", fails >= 0}, {"fails", std::max(fails, 0)},
			{"message", short_text(fails > 0 ? failure : warning, 512)}, {"seeds", seeds < 0 ? json() : json(seeds)},
			{"leechers", leechers < 0 ? json() : json(leechers)}, {"updating", updating}, {"unusable", false}};
	}

	// The info dictionary, into a file of dcd's. It can be many MiB, and the
	// disk may sleep.
	void on_info(json const &body)
	{
		auto file = std::make_shared<Fd>(take());
		Torrent *t = named(body);
		Fields(body, {"id"});
		if (!t)
			return;
		if (!t->ti)
			broken("info before the metadata");
		std::shared_ptr<lt::torrent_info const> ti = t->ti;
		std::int64_t const id = t->id;
		infos.run([this, id, file, ti]() {
			lt::span<char const> const all = ti->info_section();
			int e = 0;
			for (std::int64_t at = 0; at < all.size();)
			{
				ssize_t const n = ::write(file->fd, all.data() + at, size_t(all.size() - at));
				if (n > 0)
					at += n;
				else if (n == 0 || errno != EINTR)
				{
					e = n == 0 ? EIO : errno;
					break;
				}
			}
			file->reset();
			std::int64_t const length = all.size();
			inbox.post([this, id, e, length]() {
				Torrent *t = still(id);
				if (t && t->stage != Stage::leaving)
					answer("info", id, e != 0 ? json{{"write", e}} : json{{"length", length}});
			});
		});
	}
	Crew &infos = *new Crew("dc-bt info", 1);

	// --- what dcd hears of the torrents ---

	static constexpr clk::time_point never = clk::time_point::max();
	// libtorrent counts once a second, or a little later, what came and went, and
	// only says so when it counts the next time. By then the peer can be gone
	static constexpr std::chrono::seconds a_round{1}, all_round{60}, to_count{5};
	bool asked = false, answered = false; // libtorrent, what changed
	clk::time_point answer_until, next_round, next_all;
	clk::time_point moving_until;         // numbers change by themselves
	std::int64_t number = 0;

	// rounds: at most once a second dcd hears what changed. libtorrent is asked
	// for that, and only when something can have changed.
	void rounds(clk::time_point at)
	{
		if (asked)
		{
			if (answered || at >= answer_until)
				end_round();
			return;
		}
		if (at < next_round || out.waits())
			return;
		if (at >= next_all)
		{
			next_all = at + all_round;
			for (auto &kv : torrents)
				if (kv.second.stage == Stage::torrent)
					change(kv.second);
		}
		if (stirred.exchange(false) || connected > 0)
			moving_until = at + to_count;
		if (!any_dirty && next_round >= moving_until) // as rounds_due has it
			return;
		next_round = at + a_round;
		answer_until = at + std::chrono::seconds(5);
		asked = true;
		answered = false;
		ses->post_torrent_updates(lt::status_flags_t{}); // only which ones they are
	}

	clk::time_point rounds_due() const
	{
		if (asked)
			return answered ? clk::time_point::min() : answer_until;
		if (out.waits())
			return never; // dcd has to read first
		if (any_dirty || stirred || connected > 0 || next_round < moving_until)
			return next_round;
		return by_handle.empty() ? never : std::max(next_all, next_round);
	}

	void end_round()
	{
		asked = false;
		std::set<lt::torrent_handle> ask;
		for (auto const &kv : torrents)
			if (kv.second.stage == Stage::torrent && kv.second.dirty)
				ask.insert(kv.second.h);
		any_dirty = false;
		std::vector<std::int64_t> ids;
		if (!ask.empty())
			for (auto &s : ses->get_torrent_status([&](lt::torrent_status const &s) { return ask.count(s.handle) > 0; },
				lt::torrent_handle::query_pieces | lt::torrent_handle::query_distributed_copies))
				if (Torrent *t = of(s.handle))
				{
					t->status = std::move(s);
					t->dirty = false;
					ids.push_back(t->id);
				}
		std::string list;
		for (std::int64_t id : ids)
		{
			Torrent &t = torrents.at(id);
			see(t, false);
			lt::torrent_status const &s = t.status;
			if (is_checking(s) || s.download_payload_rate > 0 || s.upload_payload_rate > 0)
				moving_until = clk::now() + to_count;
			if (t.ti && is_finished(s) && !t.settled && !t.doubtful && !s.errc)
				ask_fence(t);
			std::string text = dump(entry_of(t));
			if (!t.touched && !t.again_whole && text == t.sent && !new_bits(t.have, t.sent_have) && !new_bits(t.complete, t.sent_complete))
				continue;
			say_bits(t);
			t.touched = t.again_whole = false;
			t.sent = std::move(text);
			if (!fits(list, t.sent))
			{
				say_changes(list, true);
				list = t.sent;
			}
		}
		if (!list.empty())
			say_changes(list, false);
	}

	void say_changes(std::string const &list, bool more)
	{
		post("{\"changes\":{\"number\":" + std::to_string(++number) + ",\"heard\":" + std::to_string(heard) + ",\"more\":" + (more ? "true" : "false") +
			",\"torrents\":[" + list + "]}}");
	}

	static bool new_bits(Bits const &is, Bits const &sent) { return is != sent && (is.any() || sent.any()); }

	void say_bits(Torrent &t)
	{
		if (!t.ti)
			return;
		if (t.again_whole || new_bits(t.have, t.sent_have))
		{
			t.sent_have = t.have;
			say("pieces", json{{"id", t.id}, {"have", t.have.hex()}});
		}
		if (t.again_whole || new_bits(t.complete, t.sent_complete))
		{
			t.sent_complete = t.complete;
			say("complete", json{{"id", t.id}, {"files", t.complete.hex()}});
		}
	}

	json entry_of(Torrent const &t)
	{
		lt::torrent_status const &s = t.status;
		bool const all = t.ti && whole(t), everything = all && has_all(s);
		json j;
		j["id"] = t.id;
		j["state"] = state_name(t, s, all);
		j["paused"] = bool(s.flags & lt::torrent_flags::paused);
		j["goal_reached"] = t.goal_reached;
		j["error"] = t.failed ? t.failed->to_json() : s.errc ? error_of(t, s.errc, lt::operation_t::unknown, static_cast<int>(s.error_file), true).to_json() : json();
		j["wanted"] = t.ti ? t.layout.bytes(t.wanted, t.wanted) : 0;
		j["done"] = t.ti ? t.layout.bytes(t.have, t.wanted) : 0;
		j["uploaded"] = std::max<std::int64_t>(0, s.all_time_upload);
		j["downloaded"] = std::max<std::int64_t>(0, s.all_time_download);
		j["down"] = std::max(0, s.download_payload_rate);
		j["up"] = std::max(0, s.upload_payload_rate);
		j["peers"] = std::max(0, s.num_peers);
		j["seeds"] = std::max(0, s.num_seeds);
		// How many complete copies the connected peers have together
		j["copies"] = !t.ti || everything || s.distributed_copies < 0 ? json() : json(std::int64_t(double(s.distributed_copies) * 1000));
		j["complete_seen"] = everything || s.last_seen_complete <= 0 ? json() : json(std::int64_t(s.last_seen_complete) / 60 * 60);
		// libtorrent announces a running torrent to DHT every 15 minutes
		// while DHT has nodes; private torrents never use it
		j["dht"] = dht_up && settings.dht_on() && !(t.ti && t.ti->priv());
		{
			// Peers found without the NAS itself (see FoundPlugin)
			std::lock_guard<std::mutex> l(t.found->mu);
			j["found"] = t.found->all.size();
			j["dht_peers"] = t.found->dht.size();
			j["dht_reply"] = t.found->dht_at > 0 ? json(t.found->dht_at) : json();
		}
		j["pieces"] = t.have.count();
		return j;
	}

	Error error_of(Torrent const &t, lt::error_code const &ec, lt::operation_t op, int file, bool stopped) const
	{
		Error e;
		e.text = ec.message();
		e.operation = op == lt::operation_t::unknown ? "" : lt::operation_name(op);
		e.number = of_the_system(ec) ? std::max(0, ec.value()) : 0;
		e.stopped = stopped;
		if (t.ti && file >= 0 && file < t.ti->num_files())
			e.file = t.numbers.to_dcd(file);
		if ((e.number == EACCES || e.number == EPERM) && e.file >= 0 && t.folder)
		{
			// libtorrent says the same of a file it may read and of one it may not
			Fd fd(::openat(t.folder->fd, t.ti->files().file_path(lt::file_index_t(file)).c_str(), O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC));
			e.access = fd.ok() ? "read" : "none";
		}
		return e;
	}

	// --- seeding goals ---

	clk::time_point seeds_due = never;

	// Seeding targets are per torrent here (libtorrent's are session wide).
	// Only torrents that have one are looked at, all in one question, and
	// again when one may have reached it.
	void check_seeding(clk::time_point at)
	{
		if (at < seeds_due)
			return;
		seeds_due = never;
		if (std::none_of(torrents.begin(), torrents.end(), [](std::pair<std::int64_t const, Torrent> const &p) { return p.second.has_goal(); }))
			return;
		std::vector<lt::torrent_status> all = ses->get_torrent_status([](lt::torrent_status const &s) {
			return !(s.flags & lt::torrent_flags::paused) && is_finished(s);
		}, lt::status_flags_t{});
		for (auto const &s : all)
		{
			// One that waits for its last blocks comes again when they are written
			Torrent *t = of(s.handle);
			if (!t || !t->has_goal() || !t->settled)
				continue;
			Goal const &g = t->goal;
			bool done = g.none;
			if (g.minutes > 0)
			{
				long long left = g.minutes * 60LL - (long long)s.finished_duration.count();
				done = done || left <= 0;
				seeds_due = std::min(seeds_due, at + std::chrono::seconds(std::max(1LL, left)));
			}
			if (g.ratio > 0)
			{
				std::int64_t base = std::max(s.all_time_download, s.total_wanted_done);
				done = done || (base > 0 && double(s.all_time_upload) / double(base) >= g.ratio);
				// Without a peer nothing is sent
				seeds_due = std::min(seeds_due, at + std::chrono::seconds(s.num_peers > 0 ? 1 : 5));
			}
			if (!done)
				continue;
			t->goal_reached = true;
			t->run = false;
			leave(*t);
			t->h.pause(lt::torrent_handle::graceful_pause);
			change(*t);
			save(*t, Need::anyway);
		}
	}

	// --- announces after a check ---
	//
	// When a check begins, libtorrent tells the trackers that the torrent
	// stopped; when it ends, the announce that it is there again is left out
	// while that one is still under way, and its answer puts the next one off
	// by the tracker's whole interval. The same happens to a torrent paused
	// and resumed quickly. Meanwhile nobody finds the torrent. So a little
	// later dc-bt looks which of these trackers did not hear of it again, and
	// has libtorrent tell them, no sooner than each of them allows.

	struct Look
	{
		std::int64_t id;
		int left; // how often more while an announce is under way
	};
	std::multimap<clk::time_point, Look> looks;
	std::set<std::int64_t> looked_for;
	clk::time_point look_next;

	// leave notes which trackers are told that the torrent stops: those that
	// heard that it started. To be called before a check or a pause.
	static void leave(Torrent &t)
	{
		for (auto const &ae : t.h.trackers())
			for (auto const &ep : ae.endpoints)
				if (std::any_of(ep.info_hashes.begin(), ep.info_hashes.end(), [](lt::announce_infohash const &ih) { return ih.start_sent; }))
					t.left.insert(ae.url);
	}

	void look_later(Torrent &t)
	{
		if (!t.left.empty() && looked_for.insert(t.id).second)
			looks.emplace(clk::now() + std::chrono::seconds(3), Look{t.id, 12});
	}

	// One at a time, a few a second: after a check of all there may be
	// hundreds.
	void check_announces(clk::time_point at)
	{
		if (looks.empty() || at < std::max(look_next, looks.begin()->first))
			return;
		look_next = at + std::chrono::milliseconds(200);
		Look l = looks.begin()->second;
		looks.erase(looks.begin());
		looked_for.erase(l.id);
		Torrent *t = still(l.id);
		if (!t || t->stage != Stage::torrent || !return_to_trackers(*t))
			return;
		if (--l.left <= 0)
		{
			t->left.clear();
			return;
		}
		looked_for.insert(l.id);
		looks.emplace(at + std::chrono::seconds(5), l);
	}

	// return_to_trackers says whether an announce is still under way.
	static bool return_to_trackers(Torrent &t)
	{
		lt::torrent_status s = t.h.status(lt::status_flags_t{});
		if ((s.flags & lt::torrent_flags::paused) || is_checking(s))
			return false; // looked at when it goes on
		auto soon = std::chrono::time_point_cast<lt::seconds32>(lt::clock_type::now()) + lt::seconds32(5);
		std::vector<lt::announce_entry> all = t.h.trackers();
		std::set<std::string> busy;
		for (size_t i = 0; i < all.size(); ++i)
		{
			if (!t.left.count(all[i].url))
				continue;
			bool missing = false;
			for (auto const &ep : all[i].endpoints)
				for (auto const &ih : ep.info_hashes)
				{
					if (ih.updating)
						busy.insert(all[i].url);
					missing = missing || (!ih.updating && !ih.start_sent && ih.fails == 0 && ih.next_announce > soon);
				}
			if (missing)
				t.h.force_reannounce(0, int(i));
		}
		t.left = std::move(busy);
		return !t.left.empty();
	}

	// --- alerts ---

	bool in_alerts = false;

	// handle_alerts notes what happened. Nothing it calls may ask for the
	// alerts again, or end a torrent: others may be looking at it.
	void handle_alerts()
	{
		if (in_alerts)
			throw std::logic_error("alerts in alerts");
		in_alerts = true;
		std::vector<lt::alert *> alerts;
		ses->pop_alerts(&alerts);
		for (lt::alert *a : alerts)
		{
			// Each for itself: one that cannot be handled takes nothing from
			// the others
			try
			{
				if (!throw_on.empty() && throw_on == a->what())
					throw std::runtime_error("as asked for");
				on_alert(a);
			}
			catch (std::exception const &e)
			{
				dlog("alert %s: %s", a->what(), e.what());
			}
			catch (...)
			{
				dlog("alert %s: failed", a->what());
			}
		}
		in_alerts = false;
	}

	void on_alert(lt::alert *a)
	{
		if (auto *ta = dynamic_cast<lt::torrent_alert *>(a))
		{
			// Others are about a torrent that was removed meanwhile
			if (Torrent *t = of(ta->handle))
				on_torrent_alert(*t, a);
			return;
		}
		if (auto *su = lt::alert_cast<lt::state_update_alert>(a))
		{
			for (auto const &s : su->status)
				if (Torrent *t = of(s.handle))
					change(*t);
			answered = true;
		}
		else if (auto *l = lt::alert_cast<lt::listen_failed_alert>(a))
			dlog("listen failed: %s", l->message().c_str());
		else if (auto *f = lt::alert_cast<lt::session_error_alert>(a))
		{
			// It stops all torrents then, and whatever it was doing is not
			// finished. Only a new one is whole again
			dlog("libtorrent cannot go on: %s", f->message().c_str());
			status = 1;
			quitting = true;
		}
		else if (auto *ls = lt::alert_cast<lt::listen_succeeded_alert>(a))
		{
			bool fresh;
			{
				std::lock_guard<std::mutex> l(self_mu);
				fresh = self_ports.insert(ls->port).second;
			}
			if (fresh)
				set_self();
			dlog("%s", ls->message().c_str());
		}
		else if (auto *x = lt::alert_cast<lt::external_ip_alert>(a))
		{
			lt::address ip = plain(x->external_address);
			if (std::find(external.begin(), external.end(), ip) == external.end())
			{
				dlog("external address: %s", ip.to_string().c_str());
				external.push_back(ip);
				if (external.size() > 8)
					external.erase(external.begin());
				set_self();
			}
		}
		else if (auto *ss = lt::alert_cast<lt::session_stats_alert>(a))
		{
			static int const idx = lt::find_metric_idx("dht.dht_nodes");
			if (dht_asked && idx >= 0)
				on_dht_nodes(ss->counters()[idx]);
		}
		else if (lt::alert_cast<lt::alerts_dropped_alert>(a))
			lost_alerts();
	}

	clk::time_point lost_until = clk::time_point::min(); // torrents that leave are looked at until then

	// Anything may have been among those that libtorrent threw away.
	void lost_alerts()
	{
		dlog("libtorrent had more to say than its queue holds");
		answered = true;
		lost_until = clk::now() + std::chrono::minutes(10);
		for (auto &kv : torrents)
		{
			Torrent &t = kv.second;
			if (!t.in_session() && t.stage != Stage::probe)
				continue;
			++t.trouble;
			change(t);
			if (!t.h.is_valid())
				continue;
			lost_flushes(t);
			if (t.stage == Stage::torrent)
				t.wrote = true; // its state may have changed
			if (!t.ti)
				if (auto ti = t.h.torrent_file())
					on_metadata(t);
			if (t.saving && !t.flush_first && !t.closing && under_way.count(t.id))
			{
				t.need = Need::anyway;
				ask_resume(t);
			}
		}
	}

	void check_leaving(clk::time_point at)
	{
		if (at >= lost_until)
			return;
		for (auto &kv : torrents)
			if (kv.second.closing && !kv.second.h.is_valid())
				closed(kv.second);
	}

	bool some_leave() const
	{
		return std::any_of(torrents.begin(), torrents.end(), [](std::pair<std::int64_t const, Torrent> const &p) { return p.second.stage == Stage::leaving; });
	}

	void on_torrent_alert(Torrent &t, lt::alert *a)
	{
		if (auto *r = lt::alert_cast<lt::save_resume_data_alert>(a))
		{
			on_resume(t, std::move(r->params));
			return;
		}
		if (auto *rf = lt::alert_cast<lt::save_resume_data_failed_alert>(a))
		{
			t.unsaved = t.unsaved || rf->error != lt::errors::resume_data_not_modified;
			if (!t.flush_first && under_way.count(t.id))
				end_save(t);
			return;
		}
		if (lt::alert_cast<lt::cache_flushed_alert>(a))
		{
			flushed(t);
			return;
		}
		if (lt::alert_cast<lt::torrent_removed_alert>(a))
		{
			closed(t);
			return;
		}
		change(t);
		if (lt::alert_cast<lt::metadata_received_alert>(a))
			on_metadata(t);
		else if (auto *c = lt::alert_cast<lt::torrent_conflict_alert>(a))
			on_conflict(t, *c);
		else if (lt::alert_cast<lt::torrent_finished_alert>(a))
		{
			// There may be blocks that wait to be written, also when it was
			// finished before
			++t.turns;
			t.settled = false;
			ask_fence(t);
		}
		else if (auto *e = lt::alert_cast<lt::file_error_alert>(a))
			on_file_error(t, *e);
		else if (auto *s = lt::alert_cast<lt::state_changed_alert>(a))
		{
			++t.turns;
			if (s->state == lt::torrent_status::downloading || s->state == lt::torrent_status::downloading_metadata)
				t.wrote = true;
			if (s->prev_state == lt::torrent_status::checking_files)
			{
				look_later(t);
				checked.insert(t.id);
			}
			if (s->prev_state == lt::torrent_status::checking_resume_data && t.loading)
			{
				t.loading = false;
				if (t.unsaved)
					save(t, Need::anyway);
			}
		}
		else if (lt::alert_cast<lt::torrent_resumed_alert>(a))
		{
			look_later(t);
			seeds_due = clk::now();
		}
	}

	std::set<std::int64_t> checked;

	// after_checks: what is there is known now, so libtorrent may be told that
	// a file dcd does not want is not wanted when a part of it is missing.
	void after_checks()
	{
		std::set<std::int64_t> ids;
		ids.swap(checked);
		for (std::int64_t id : ids)
		{
			Torrent *t = still(id);
			if (!t || !t->ti || t->stage != Stage::torrent)
				continue;
			look(*t);
			if (choose_files(*t))
				save(*t, Need::anyway);
		}
	}

	void on_file_error(Torrent &t, lt::file_error_alert const &e)
	{
		++t.trouble;
		if (t.stage != Stage::torrent)
		{
			// Of one that leaves only what is true is saved
			t.doubtful = t.doubtful || (t.stage == Stage::leaving && t.wrote && !t.settled && t.h.is_valid() && has_all(t.h.status(lt::status_flags_t{})));
			return;
		}
		if (!t.ti && t.h.torrent_file())
			return; // of metadata that was refused, which says why
		dlog("%s: %s", t.name.c_str(), e.message().c_str());
		lt::torrent_status const s = t.h.status(lt::status_flags_t{});
		int file = -1;
		if (t.ti)
		{
			std::string const name = e.filename(), folder = "/proc/self/fd/" + std::to_string(t.folder->fd) + "/";
			lt::file_storage const &fs = t.ti->files();
			if (name.compare(0, folder.size(), folder) == 0)
				for (lt::file_index_t i : fs.file_range())
					if (name.compare(folder.size(), std::string::npos, fs.file_path(i)) == 0)
					{
						file = static_cast<int>(i);
						break;
					}
		}
		bool stopped(s.flags & lt::torrent_flags::paused);
		if (t.wrote && !t.settled && has_all(s))
		{
			// Everything had arrived, and libtorrent no longer knows what was
			// not written yet: it would go on with pieces that are not there
			t.doubtful = stopped = true;
			t.run = false;
			leave(t);
			t.h.pause();
		}
		if (t.failed && t.failed->operation == lt::operation_name(lt::operation_t::file_write) && e.op == lt::operation_t::file_read)
			t.failed->stopped = stopped; // it cannot read what was not written, and that is the reason to tell
		else
			t.failed.reset(new Error(error_of(t, e.error, e.op, file, stopped)));
	}

	// Why metadata cannot be used for t.
	static std::string refused(lt::torrent_info const &ti, Torrent const &t)
	{
		if (!is_name(ti.info_hashes(), t.name))
			return "the metadata of another torrent";
		try
		{
			too_long(ti);
		}
		catch (std::exception const &e)
		{
			return e.what();
		}
		return "";
	}

	void on_metadata(Torrent &t)
	{
		auto ti = t.h.torrent_file();
		if (!ti || t.ti)
			return;
		if (t.stage != Stage::torrent && t.stage != Stage::probe)
			return;
		std::string why = refused(*ti, t);
		if (why.empty())
			if (Torrent *o = other(ti->info_hashes(), t))
				why = o->stage == Stage::probe ? "" : "the torrent is there already";
		if (!why.empty())
		{
			stop_with(t, why);
			return;
		}
		if (t.stage == Stage::probe)
		{
			end_probe(t);
			found(t, ti);
			return;
		}
		take_names(t, ti->info_hashes());
		know(t, ti);
		say_metadata(t);
		tell_probes(t);
		save(t, Need::anyway);
	}

	void stop_with(Torrent &t, std::string const &why)
	{
		dlog("%s: %s", t.name.c_str(), why.c_str());
		t.h.pause();
		t.run = false;
		t.failed.reset(new Error);
		t.failed->text = why;
		t.failed->stopped = true;
		change(t);
	}

	// Two links can turn out to be the same torrent, one with its v1 info hash
	// and one with the v2 one. libtorrent stops both then. The one that was there
	// first goes on.
	void on_conflict(Torrent &t, lt::torrent_conflict_alert const &c)
	{
		Torrent *o = of(c.conflicting_torrent);
		if (!o || o == &t)
			return;
		for (Torrent *p : {&t, o})
			if (p->stage == Stage::probe && !p->ti && c.metadata && refused(*c.metadata, *p).empty())
			{
				end_probe(*p);
				found(*p, c.metadata);
			}
		Torrent &first = t.id < o->id ? t : *o, &second = t.id < o->id ? *o : t;
		bool const both = first.stage == Stage::torrent && second.stage == Stage::torrent;
		for (Torrent *p : {&first, &second})
		{
			if (p->stage != Stage::torrent)
				continue;
			if (both && p == &second)
			{
				stop_with(*p, "the torrent is there already");
				continue;
			}
			p->h.clear_error();
			if (p->run)
				p->h.resume();
		}
	}

	// announce_dht runs when DHT has nodes for the first time, or again after
	// bootstrap retries: a torrent added or resumed before that (dcd adds
	// every task right after dc-bt starts) asked a DHT without nodes, found
	// nobody, and libtorrent asks again only on its round, up to 15 minutes
	// later. Running torrents without a connection ask now.
	void announce_dht()
	{
		int n = 0;
		std::vector<lt::torrent_status> all = ses->get_torrent_status([](lt::torrent_status const &s) {
			return !(s.flags & lt::torrent_flags::paused) && s.num_peers == 0 && !s.is_seeding;
		}, lt::status_flags_t{});
		for (auto const &s : all)
			if (Torrent *t = of(s.handle))
			{
				t->h.force_dht_announce();
				++n;
			}
		if (n > 0)
			dlog("DHT is up: asking it for the peers of %d torrents", n);
	}

	// check_dht asks for the session counters to see whether DHT has nodes.
	// libtorrent resolves the bootstrap nodes once, when DHT starts, and does
	// not retry when that fails (no network yet when the NAS boots); turning
	// DHT off and on again resolves them again.
	void check_dht(clk::time_point at)
	{
		if (at < dht_next)
			return;
		if (!settings.dht_on())
		{
			dht_asked = false;
			dht_up = false;
			dht_tries = 0;
			dht_next = at + std::chrono::minutes(5);
			return;
		}
		// Asked again a minute later if the answer never comes
		dht_asked = true;
		dht_next = at + std::chrono::minutes(1);
		ses->post_session_stats();
	}

	void on_dht_nodes(std::int64_t nodes)
	{
		dht_asked = false;
		auto const at = clk::now();
		if (nodes > 0 || !settings.dht_on())
		{
			if (nodes > 0 && !dht_up)
				announce_dht();
			dht_up = nodes > 0;
			dht_tries = 0;
			dht_next = at + std::chrono::minutes(5);
			return;
		}
		dht_up = false;
		static const int waits[] = {5, 10, 20, 30};
		dht_next = at + std::chrono::minutes(waits[std::min(dht_tries, 3)]);
		++dht_tries;
		dlog("DHT has no nodes: looking up the bootstrap nodes again (try %d)", dht_tries);
		lt::settings_pack off, on;
		off.set_bool(lt::settings_pack::enable_dht, false);
		on.set_bool(lt::settings_pack::enable_dht, true);
		ses->apply_settings(off);
		ses->apply_settings(on);
	}

	// --- the loop ---

	int take()
	{
		int const d = in.take_descriptor();
		if (d < 0)
			broken("a descriptor too few");
		return d;
	}

	void on_message(std::string const &text)
	{
		json m;
		try
		{
			m = json::parse(text);
		}
		catch (std::exception const &e)
		{
			broken(e.what());
		}
		if (!m.is_object() || m.size() != 1)
			broken("a message with more than one kind");
		using Handler = void (Engine::*)(json const &);
		static std::map<std::string, Handler> const handlers = {
			{"hello", &Engine::hello},
			{"settings", &Engine::on_settings},
			{"read_file", &Engine::on_read_file},
			{"read_link", &Engine::on_read_link},
			{"resume_data", &Engine::on_resume_data},
			{"add", &Engine::on_add},
			{"probe", &Engine::on_probe},
			{"info", &Engine::on_info},
			{"set_running", &Engine::on_set_running},
			{"set_limits", &Engine::on_set_limits},
			{"set_files", &Engine::on_set_files},
			{"set_sequential", &Engine::on_set_sequential},
			{"set_goal", &Engine::on_set_goal},
			{"set_trackers", &Engine::on_set_trackers},
			{"set_guard", &Engine::on_set_guard},
			{"set_path", &Engine::on_set_path},
			{"refresh_peers", &Engine::on_refresh_peers},
			{"remove", &Engine::on_remove},
			{"forget", &Engine::on_forget},
			{"list_files", &Engine::on_list_files},
			{"list_peers", &Engine::on_list_peers},
			{"list_trackers", &Engine::on_list_trackers},
			{"tell_all", &Engine::on_tell_all},
			{"ping", &Engine::on_ping},
			{"quit", &Engine::on_quit},
		};
		std::string const &kind = m.begin().key();
		auto const at = handlers.find(kind);
		if (at == handlers.end())
			broken("an unknown message: " + kind.substr(0, 64));
		if (!greeted && kind != "hello")
			broken(kind + " before hello");
		++heard;
		try
		{
			(this->*at->second)(m.begin().value());
		}
		catch (Wrong const &w)
		{
			broken(kind + " with a wrong field: " + w.field);
		}
		catch (std::exception const &e)
		{
			// Its answer would never come
			dlog("%s: %s", kind.c_str(), e.what());
			::_exit(1);
		}
	}

	void on_tell_all(json const &body)
	{
		Fields(body, {});
		for (auto &kv : torrents)
			if (kv.second.stage == Stage::torrent)
			{
				kv.second.again_whole = true;
				change(kv.second);
			}
	}

	void on_ping(json const &body) { say("pong", json{{"number", Fields(body, {"number"}).number("number", 0, max_number)}}); }

	void on_quit(json const &body)
	{
		Fields(body, {});
		quitting = true;
	}

	// read works off some of the messages that are there.
	void read()
	{
		more_in = false;
		std::string text;
		for (int n = 0; n < 64 && !quitting; ++n)
		{
			switch (in.next(text))
			{
			case messages::reader::got::message:
				on_message(text);
				break;
			case messages::reader::got::nothing:
				return;
			case messages::reader::got::closed:
				// dcd is gone, or wants nothing more of this one
				dlog("the connection to dcd ended");
				::_exit(0);
			case messages::reader::got::broken:
				broken(in.wrong());
			}
		}
		more_in = true;
	}

	bool threads_wait() const { return writer.stuck || lookups.crew.stuck || infos.stuck; }
	clk::time_point threads_next;

	// start_threads tries again for the work that waits for a thread, at most
	// once a second.
	void start_threads(clk::time_point at)
	{
		if (at < threads_next || !threads_wait())
			return;
		threads_next = at + std::chrono::seconds(1);
		writer.again();
		lookups.crew.again();
		infos.again();
	}

	clk::time_point last_guard;

	// work does what is due.
	void work()
	{
		auto const at = clk::now();
		start_threads(at);
		if (ses)
			handle_alerts();
		for (auto &f : inbox.take())
			f();
		if (!ses)
			return;
		after_fences();
		after_checks();
		save_more(); // what made room may be a torrent that is gone
		tick(!by_handle.empty());
		check_leaving(at);
		if (!quitting)
		{
			check_dht(at);
			if (at - last_guard > std::chrono::seconds(60))
				update_guard(false);
			check_seeding(at);
			check_announces(at);
			if (at - last_save > std::chrono::minutes(5))
			{
				last_save = at;
				save_changes();
			}
			rounds(at);
		}
		give_fences();
	}

	// due is when there is something to do again if nobody asks for anything.
	// Nothing here happens at a fixed pace: an idle dc-bt sleeps.
	clk::time_point due() const
	{
		if (more_in && !quitting)
			return clk::time_point::min();
		clk::time_point next = threads_wait() ? threads_next : never;
		if (!ses)
			return next;
		for (std::int64_t id : to_fence)
		{
			auto const t = torrents.find(id);
			if (t != torrents.end() && t->second.fence.wait == 0)
				return clk::time_point::min();
		}
		if (!fenced.empty() || !checked.empty())
			return clk::time_point::min();
		if (clk::now() < lost_until && some_leave())
			next = std::min(next, clk::now() + std::chrono::seconds(1));
		if (quitting)
			return next;
		next = std::min({next, dht_next, last_guard + std::chrono::seconds(60), last_save + std::chrono::minutes(5), seeds_due, rounds_due()});
		if (!looks.empty())
			next = std::min(next, std::max(look_next, looks.begin()->first));
		return next;
	}

	// wait sleeps until something happens, or until then.
	void wait(clk::time_point until)
	{
		struct pollfd fds[2] = {{g_wake, POLLIN, 0}, {0, 0, 0}};
		if (!quitting)
			fds[1].events = POLLIN;
		if (out.waits())
			fds[1].events = short(fds[1].events | POLLOUT);
		if (fds[1].events == 0)
			fds[1].fd = -1; // poll would report its end again and again
		int ms = -1;
		if (until != never)
		{
			auto const left = until <= clk::now() ? clk::duration::zero() : until - clk::now();
			ms = left == clk::duration::zero() ? 0 : int(std::min<long long>(3600000, std::chrono::duration_cast<std::chrono::milliseconds>(left).count() + 1));
		}
		if (::poll(fds, 2, ms) <= 0)
			return;
		if (fds[0].revents & POLLIN)
		{
			std::uint64_t times;
			ssize_t got = ::read(g_wake, &times, sizeof times);
			(void)got;
		}
		if (fds[1].revents & (POLLOUT | POLLERR | POLLHUP))
			out.flush();
	}

	void run()
	{
		while (!g_stop && !quitting)
		{
			// Nothing that goes wrong with one check ends the engine
			try
			{
				wait(due());
				read();
				work();
			}
			catch (std::exception const &e)
			{
				in_alerts = false;
				dlog("error: %s", e.what());
				::usleep(100000);
			}
			catch (...)
			{
				in_alerts = false;
				dlog("error");
				::usleep(100000);
			}
		}
		stop();
	}

	bool all_done() const { return under_way.empty() && to_save.empty() && session_writes == 0 && forgetting.empty() && !some_leave(); }

	// stop saves the state of all torrents. It has no time limit of its own:
	// dcd ends dc-bt when it takes too long.
	[[noreturn]] void stop()
	{
		quitting = true;
		dlog("shutting down");
		if (ses)
		{
			ses->pause(); // nothing more arrives, and the trackers hear of it
			for (auto &kv : torrents)
				if (kv.second.stage == Stage::torrent)
				{
					kv.second.touched = false;
					save(kv.second, kv.second.unsaved || kv.second.wrote ? Need::anyway : Need::modified);
				}
			save_session();
			while (!all_done())
			{
				try
				{
					wait(due());
					work();
				}
				catch (std::exception const &e)
				{
					in_alerts = false;
					dlog("saving: %s", e.what());
					::usleep(100000);
				}
			}
			ses.reset();
		}
		// Threads that still look something up go down with the process; nothing
		// is taken from under them
		::_exit(status);
	}
};

static int read_named(char const *path, std::vector<char> &out)
{
	Fd fd(::open(path, O_RDONLY | O_CLOEXEC));
	return fd.ok() ? read_fd(fd.fd, size_t(64) << 20, out) : errno;
}

// check_resume says whether resume data fits a torrent, for a person who asks.
static int check_resume(char const *fr, char const *tf)
{
	std::vector<char> rb, tb;
	if (read_named(fr, rb) != 0 || read_named(tf, tb) != 0)
	{
		printf("cannot read files\n");
		return 2;
	}
	lt::error_code ec;
	auto ti = std::make_shared<lt::torrent_info>(lt::span<char const>(tb.data(), long(tb.size())), ec, lt::from_span);
	if (ec)
	{
		printf("torrent: %s\n", ec.message().c_str());
		return 1;
	}
	lt::add_torrent_params p = lt::read_resume_data(rb, ec);
	if (ec)
	{
		printf("resume: %s\n", ec.message().c_str());
		return 1;
	}
	bool match = p.info_hashes.v1 == ti->info_hashes().v1 || p.info_hashes.v1.is_all_zeros();
	printf("usable=%d pieces=%d/%d have=%d save_path_set=%d\n", match ? 1 : 0, p.have_pieces.size(), ti->num_pieces(), p.have_pieces.count(),
		p.save_path.empty() ? 0 : 1);
	return match ? 0 : 1;
}

int main(int argc, char **argv)
{
	char const *writable = start::protect_relro();
	static Engine &e = *new Engine; // threads may use it until the very end
	for (int i = 1; i < argc; ++i)
	{
		std::string const a = argv[i];
		if (a == "--version")
		{
			printf("dc-bt %s libtorrent %s\n", DCBT_VERSION, LIBTORRENT_VERSION);
			return 0;
		}
		if (a == "--check-resume" && i + 2 < argc)
			return check_resume(argv[i + 1], argv[i + 2]);
		// Both for the tests of dcd: see handle_alerts and fits
		if (a == "--throw-on" && i + 1 < argc)
			e.throw_on = argv[++i];
		else if (a == "--most-list" && i + 1 < argc)
			e.most_list = size_t(std::max(1, atoi(argv[++i])));
		else
		{
			fprintf(stderr, "dc-bt is started by dcd\n");
			return 2;
		}
	}
	if (!start::take_filter(0))
	{
		dlog("not started by dcd");
		return 2;
	}
	g_wake = ::eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
	if (g_wake < 0)
	{
		dlog("cannot start: %s", strerror(errno));
		return 1;
	}
	if (writable)
		dlog("the relocated data stays writable: %s", writable);
	signal(SIGTERM, on_signal);
	signal(SIGINT, on_signal);
	signal(SIGPIPE, SIG_IGN);
	umask(0002);
	e.run();
}
