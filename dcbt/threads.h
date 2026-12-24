// threads.h - what takes longer than the loop may wait.
//
// The loop waits for nothing but dcd and libtorrent. Writing to the disk and
// looking names up run in threads of their own; what comes of it goes into the
// inbox, for the loop to go on with. The objects here are never destroyed: a
// thread may still use them when dc-bt ends.

#ifndef DCBT_THREADS_H
#define DCBT_THREADS_H

#include <atomic>
#include <cerrno>
#include <condition_variable>
#include <cstdint>
#include <cstring>
#include <deque>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <set>
#include <string>
#include <thread>
#include <vector>

#include <fcntl.h>
#include <netdb.h>
#include <pthread.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/address.hpp>
#include <libtorrent/bencode.hpp>
#include <libtorrent/entry.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/write_resume_data.hpp>

#include "log.h"

namespace lt = libtorrent;

static int g_wake = -1; // an eventfd: ends the wait of the loop

// wake may be called from any thread, and by a signal.
static void wake()
{
	std::uint64_t one = 1;
	ssize_t n = ::write(g_wake, &one, sizeof one);
	(void)n; // full: it is awake
}

// A descriptor that is closed with this.
struct Fd
{
	int fd = -1;
	Fd() = default;
	explicit Fd(int f) : fd(f) {}
	Fd(Fd const &) = delete;
	Fd &operator=(Fd const &) = delete;
	Fd(Fd &&o) noexcept : fd(o.fd) { o.fd = -1; }
	Fd &operator=(Fd &&o) noexcept
	{
		if (this != &o)
		{
			reset();
			fd = o.fd;
			o.fd = -1;
		}
		return *this;
	}
	~Fd() { reset(); }
	void reset()
	{
		if (fd >= 0)
			::close(fd);
		fd = -1;
	}
	bool ok() const { return fd >= 0; }
};

struct Inbox
{
	std::mutex mu;
	std::vector<std::function<void()>> calls;

	void post(std::function<void()> f)
	{
		{
			std::lock_guard<std::mutex> l(mu);
			calls.push_back(std::move(f));
		}
		wake();
	}

	std::vector<std::function<void()>> take()
	{
		std::vector<std::function<void()>> out;
		std::lock_guard<std::mutex> l(mu);
		out.swap(calls);
		return out;
	}
};
static Inbox &inbox = *new Inbox;

// Work for threads of its own. When none can be started (no memory for it) the
// work waits, and the loop tries again: nobody else may come who
// brings more of it, least of all somebody who waits for an answer.
struct Workers
{
	char const *name;
	std::mutex mu;
	std::atomic<bool> stuck{false}; // work waits for a thread

	explicit Workers(char const *n) : name(n) {}
	virtual ~Workers() = default;

	// again tries once more, if there is a need.
	void again()
	{
		if (!stuck)
			return;
		std::lock_guard<std::mutex> l(mu);
		more();
	}

protected:
	virtual void work() = 0; // what a thread does
	virtual void more() = 0; // starts the threads that are missing; mu is held

	bool start()
	{
		try
		{
			std::thread([this]() { work(); }).detach();
			stuck = false;
			return true;
		}
		catch (std::exception const &e)
		{
			if (!stuck.exchange(true))
				dlog("%s: cannot start a thread, trying again: %s", name, e.what());
			return false;
		}
	}
};

// The thread that writes and deletes the files of the state folder. What waits
// when it gets to it is done together: everything is written, then synced, then
// renamed into place, so many files cost as much waiting for the disk as one.
// The folder is only known by its descriptor.
struct Writer : Workers
{
	struct Job
	{
		std::string name;                 // of the file; empty: only sync
		bool remove = false;              // in place of writing it
		std::string content;
		std::shared_ptr<lt::add_torrent_params> resume; // in place of content
		std::shared_ptr<Fd> data;         // a folder: what is in its file system is on the disk before the file says so
		std::function<void(bool)> done;   // in the loop, when all jobs before this are done too
	};

	int folder = -1;
	std::condition_variable cv;
	std::deque<Job> jobs;
	bool running = false;

	using Workers::Workers;

	void put(Job j)
	{
		std::lock_guard<std::mutex> l(mu);
		jobs.push_back(std::move(j));
		more();
		cv.notify_one();
	}

	void more() override
	{
		if (!running)
			running = start();
	}

	void work() override
	{
		pthread_setname_np(pthread_self(), name);
		for (;;)
		{
			std::vector<Job> batch;
			{
				std::unique_lock<std::mutex> l(mu);
				cv.wait(l, [this]() { return !jobs.empty(); });
				batch.assign(std::make_move_iterator(jobs.begin()), std::make_move_iterator(jobs.end()));
				jobs.clear();
			}
			std::vector<char> ok(batch.size(), 0);
			try
			{
				write(batch, ok);
			}
			catch (std::exception const &e)
			{
				dlog("writing: %s", e.what());
			}
			// The folders are not needed any more when somebody hears of it
			for (Job &j : batch)
				j.data.reset();
			for (size_t i = 0; i < batch.size(); ++i)
				if (batch[i].done)
				{
					std::function<void(bool)> done = std::move(batch[i].done);
					bool good = ok[i] != 0;
					inbox.post([done, good]() { done(good); });
				}
		}
	}

	static std::string temp_of(std::string const &file) { return file + ".tmp"; }

	bool write_temp(std::string const &file, char const *data, size_t len)
	{
		std::string tmp = temp_of(file);
		::unlinkat(folder, tmp.c_str(), 0); // one may have been left behind
		Fd fd(::openat(folder, tmp.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600));
		if (!fd.ok())
			return false;
		size_t off = 0;
		bool ok = true;
		while (ok && off < len)
		{
			ssize_t n = ::write(fd.fd, data + off, len - off);
			if (n > 0)
				off += size_t(n);
			else
				ok = n < 0 && errno == EINTR;
		}
		int e = errno;
		if (ok)
			::sync_file_range(fd.fd, 0, 0, SYNC_FILE_RANGE_WRITE); // begun, for the sync that follows
		else
			::unlinkat(folder, tmp.c_str(), 0);
		errno = e;
		return ok;
	}

	bool sync_temp(std::string const &file)
	{
		Fd fd(::openat(folder, temp_of(file).c_str(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC));
		return fd.ok() && ::fsync(fd.fd) == 0;
	}

	bool store(Job &j)
	{
		if (!j.resume)
			return write_temp(j.name, j.content.data(), j.content.size());
		lt::entry e = lt::write_resume_data(*j.resume);
		size_t size = 4096;
		if (j.resume->ti)
			size += size_t(j.resume->ti->info_section().size()) + size_t(j.resume->have_pieces.size());
		j.resume.reset();
		std::vector<char> b;
		b.reserve(size); // the metadata may be many MiB, and growing would copy it
		lt::bencode(std::back_inserter(b), e);
		e = lt::entry();
		return write_temp(j.name, b.data(), b.size());
	}

	void write(std::vector<Job> &batch, std::vector<char> &ok)
	{
		// Of several versions of a file only the last is written
		std::map<std::string, size_t> last;
		for (size_t i = 0; i < batch.size(); ++i)
			if (!batch[i].name.empty())
				last[batch[i].name] = i;

		// What the files say about data is only said once that is on the disk,
		// whatever ends dc-bt or the NAS between two of these steps. The data
		// of all torrents in a file system is synced at once
		std::vector<char> synced(batch.size(), 1);
		std::map<dev_t, bool> systems;
		for (size_t i = 0; i < batch.size(); ++i)
		{
			if (!batch[i].data)
				continue;
			struct stat st;
			if (::fstat(batch[i].data->fd, &st) != 0)
			{
				synced[i] = 0;
				continue;
			}
			auto s = systems.find(st.st_dev);
			if (s == systems.end())
			{
				s = systems.emplace(st.st_dev, ::syncfs(batch[i].data->fd) == 0).first;
				if (!s->second)
					dlog("cannot sync the data: %s", strerror(errno));
			}
			synced[i] = s->second;
		}

		// All are written before the first is synced: that takes the others
		// along
		std::set<std::string> right;
		for (auto const &w : last)
			if (!synced[w.second])
				continue;
			else if (batch[w.second].remove || store(batch[w.second]))
				right.insert(w.first);
			else
				dlog("cannot write %s: %s", in_quotes(w.first).c_str(), strerror(errno));
		bool changed = false;
		for (auto it = right.begin(); it != right.end();)
		{
			std::string const &file = *it;
			bool good;
			if (batch[last[file]].remove)
				good = ::unlinkat(folder, file.c_str(), 0) == 0 || errno == ENOENT;
			else
				good = sync_temp(file) && ::renameat(folder, temp_of(file).c_str(), folder, file.c_str()) == 0;
			if (good)
			{
				changed = true;
				++it;
				continue;
			}
			dlog("cannot %s %s: %s", batch[last[file]].remove ? "delete" : "write", in_quotes(file).c_str(), strerror(errno));
			::unlinkat(folder, temp_of(file).c_str(), 0);
			it = right.erase(it);
		}
		if (changed)
			::fsync(folder);
		for (size_t i = 0; i < batch.size(); ++i)
			ok[i] = synced[i] && (batch[i].name.empty() || right.count(batch[i].name) > 0);
	}
};
static Writer &writer = *new Writer("dc-bt state");
// A few threads for work that comes in pieces, started when there is some.
struct Crew : Workers
{
	int const most; // threads; the last one only for urgent work
	std::deque<std::function<void()>> todo;
	int urgent = 0; // of them, at the front
	int running = 0;

	Crew(char const *n, int m) : Workers(n), most(m) {}

	void run(std::function<void()> f, bool first = false)
	{
		std::lock_guard<std::mutex> l(mu);
		if (first)
		{
			todo.insert(todo.begin() + urgent, std::move(f));
			++urgent;
		}
		else
			todo.push_back(std::move(f));
		if (running < limit() && start())
			++running;
	}

	int limit() const { return urgent > 0 || most == 1 ? most : most - 1; }

	void more() override
	{
		stuck = !todo.empty() && running < limit(); // those that run may have done it all
		for (size_t n = todo.size(); n > 0 && running < limit() && start(); --n)
			++running;
	}

	void work() override
	{
		pthread_setname_np(pthread_self(), name);
		for (;;)
		{
			std::function<void()> f;
			{
				std::lock_guard<std::mutex> l(mu);
				if (todo.empty() || (urgent == 0 && most > 1 && running == most))
				{
					--running;
					return;
				}
				f = std::move(todo.front());
				todo.pop_front();
				if (urgent > 0)
					--urgent;
			}
			try
			{
				f();
			}
			catch (std::exception const &e)
			{
				dlog("%s: %s", name, e.what());
			}
		}
	}
};

// Names are looked up by a few threads only: without a DNS server each
// lookup takes many seconds, and there may be hundreds after a start.
struct Lookups
{
	using Done = std::function<void(bool, std::vector<lt::address> const &)>;
	static constexpr int most = 4;
	Crew crew{"dc-bt lookup", most};
	std::mutex mu;
	std::map<std::string, std::vector<Done>> waiting; // by name: looked up once for all who ask

	// ask calls done in the loop, with false when the name leads
	// nowhere.
	void ask(std::string const &host, Done done, bool first = false)
	{
		{
			std::lock_guard<std::mutex> l(mu);
			auto r = waiting.emplace(host, std::vector<Done>());
			r.first->second.push_back(std::move(done));
			if (!r.second)
				return;
		}
		crew.run([this, host]() {
			std::vector<lt::address> found;
			bool ok = look_up(host, found);
			std::vector<Done> all;
			{
				std::lock_guard<std::mutex> l(mu);
				all.swap(waiting[host]);
				waiting.erase(host);
			}
			for (auto &d : all)
				inbox.post([d, ok, found]() { d(ok, found); });
		}, first);
	}

	static bool look_up(std::string const &host, std::vector<lt::address> &out)
	{
		struct addrinfo hints, *res = nullptr;
		std::memset(&hints, 0, sizeof hints);
		hints.ai_socktype = SOCK_STREAM;
		if (getaddrinfo(host.c_str(), nullptr, &hints, &res) != 0)
			return false;
		for (struct addrinfo *i = res; i; i = i->ai_next)
		{
			if (i->ai_family == AF_INET)
			{
				lt::address_v4::bytes_type b;
				std::memcpy(b.data(), &reinterpret_cast<struct sockaddr_in *>(i->ai_addr)->sin_addr, 4);
				out.push_back(lt::address_v4(b));
			}
			else if (i->ai_family == AF_INET6)
			{
				lt::address_v6::bytes_type b;
				std::memcpy(b.data(), &reinterpret_cast<struct sockaddr_in6 *>(i->ai_addr)->sin6_addr, 16);
				out.push_back(lt::address_v6(b));
			}
		}
		freeaddrinfo(res);
		return true;
	}
};
static Lookups &lookups = *new Lookups;

#endif
