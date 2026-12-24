// guard.h - the address guard.
//
// Regular users' torrents must not reach the NAS itself: the same rule as in
// dc-dl and dcd (loopback, link-local, unspecified, multicast and the NAS's own
// addresses; LAN hosts are fine).
// The session IP filter blocks these addresses and only torrents added with
// guard apply it (torrent_flags::apply_ip_filter), so trackers, web seeds and
// peers are checked after their names resolve. Through a proxy that resolves
// names itself the target stays unknown, so literal addresses (and localhost)
// are also removed from guarded torrents when they are added. An HTTP proxy
// for trackers that runs on the NAS itself is let through the filter, or no
// torrent could reach it.

#ifndef DCBT_GUARD_H
#define DCBT_GUARD_H

#include <algorithm>
#include <cctype>
#include <cerrno>
#include <cstring>
#include <string>
#include <tuple>
#include <vector>

#include <arpa/inet.h>
#include <ifaddrs.h>
#include <netinet/in.h>
#include <strings.h>

#include <libtorrent/address.hpp>
#include <libtorrent/ip_filter.hpp>
#include <libtorrent/parse_url.hpp>

namespace lt = libtorrent;

// The addresses of the NAS. As long as they are not known, each address could be
// one of them.
struct Own
{
	bool known = false;
	std::vector<lt::address> all;

	bool has(lt::address const &a) const { return !known || std::find(all.begin(), all.end(), a) != all.end(); }
	bool operator==(Own const &o) const { return known == o.known && all == o.all; }
};

static bool forbidden_v4(lt::address_v4 const &a)
{
	auto b = a.to_bytes();
	return b[0] == 127 || b[0] == 0 || (b[0] == 169 && b[1] == 254) || b[0] >= 224;
}

static bool forbidden_addr(lt::address const &a, Own const &own)
{
	if (a.is_v4())
	{
		if (forbidden_v4(a.to_v4()))
			return true;
	}
	else
	{
		lt::address_v6 v6 = a.to_v6();
		if (v6.is_loopback() || v6.is_unspecified() || v6.is_link_local() || v6.is_multicast())
			return true;
		if (v6.is_v4_mapped())
			return forbidden_addr(lt::make_address_v4(lt::v4_mapped, v6), own);
	}
	return own.has(a);
}

// literal_address reads a host that names an address by itself: IPv6, or
// IPv4 in any form the C library's resolver takes as one (2130706433,
// 0x7f.1, 127.1 are all 127.0.0.1), so a name lookup cannot see it otherwise.
static bool literal_address(std::string const &host, lt::address &out)
{
	lt::error_code ec;
	out = lt::make_address(host, ec);
	if (!ec)
		return true;
	struct in_addr in;
	if (host.empty() || inet_aton(host.c_str(), &in) == 0)
		return false;
	lt::address_v4::bytes_type b;
	std::memcpy(b.data(), &in, 4);
	out = lt::address_v4(b);
	return true;
}

// forbidden_url: a tracker or web seed whose host is a forbidden literal
// address or localhost.
static bool forbidden_url(std::string const &url, Own const &own)
{
	lt::error_code ec;
	std::string host;
	std::tie(std::ignore, std::ignore, host, std::ignore, std::ignore) = lt::parse_url_components(url, ec);
	if (ec)
		return false;
	std::string lower = host;
	std::transform(lower.begin(), lower.end(), lower.begin(), [](unsigned char c) { return char(std::tolower(c)); });
	while (!lower.empty() && lower.back() == '.')
		lower.pop_back();
	if (lower == "localhost" || (lower.size() > 10 && lower.compare(lower.size() - 10, 10, ".localhost") == 0))
		return true;
	lt::address a;
	return literal_address(host, a) && forbidden_addr(a, own);
}

// own_addresses reads them. Returns an errno.
static int own_addresses(std::vector<lt::address> &out)
{
	struct ifaddrs *ifa = nullptr;
	if (getifaddrs(&ifa) != 0)
		return errno != 0 ? errno : EIO;
	for (struct ifaddrs *i = ifa; i; i = i->ifa_next)
	{
		if (!i->ifa_addr)
			continue;
		if (i->ifa_addr->sa_family == AF_INET)
		{
			auto const *s = reinterpret_cast<struct sockaddr_in const *>(i->ifa_addr);
			lt::address_v4::bytes_type b;
			std::memcpy(b.data(), &s->sin_addr, 4);
			out.push_back(lt::address_v4(b));
		}
		else if (i->ifa_addr->sa_family == AF_INET6)
		{
			auto const *s = reinterpret_cast<struct sockaddr_in6 const *>(i->ifa_addr);
			lt::address_v6::bytes_type b;
			std::memcpy(b.data(), &s->sin6_addr, 16);
			out.push_back(lt::address_v6(b));
		}
	}
	freeifaddrs(ifa);
	std::sort(out.begin(), out.end());
	out.erase(std::unique(out.begin(), out.end()), out.end());
	return out.empty() ? ENODEV : 0; // there is always loopback
}

// guard_filter blocks the forbidden ranges and the NAS's own addresses (also
// as IPv4-mapped IPv6), except allow: the HTTP proxy trackers go through
// when it runs on the NAS itself, which libtorrent checks against the filter.
// Without the NAS's addresses it blocks everything.
static lt::ip_filter guard_filter(Own const &own, std::vector<lt::address> const &allow)
{
	lt::ip_filter f;
	auto block = [&](char const *a, char const *b) { f.add_rule(lt::make_address(a), lt::make_address(b), lt::ip_filter::blocked); };
	if (!own.known)
	{
		block("0.0.0.0", "255.255.255.255");
		block("::", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
		return f;
	}
	block("0.0.0.0", "0.255.255.255");
	block("127.0.0.0", "127.255.255.255");
	block("169.254.0.0", "169.254.255.255");
	block("224.0.0.0", "255.255.255.255");
	block("::", "::1");
	block("fe80::", "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
	block("ff00::", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
	block("::ffff:0.0.0.0", "::ffff:0.255.255.255");
	block("::ffff:127.0.0.0", "::ffff:127.255.255.255");
	block("::ffff:169.254.0.0", "::ffff:169.254.255.255");
	block("::ffff:224.0.0.0", "::ffff:255.255.255.255");
	auto rule = [&](lt::address const &a, std::uint32_t flags) {
		f.add_rule(a, a, flags);
		if (a.is_v4())
		{
			lt::address m = lt::make_address_v6(lt::v4_mapped, a.to_v4());
			f.add_rule(m, m, flags);
		}
	};
	for (auto const &a : own.all)
		rule(a, lt::ip_filter::blocked);
	for (auto const &a : allow)
		rule(a, 0);
	return f;
}

static bool is_udp(std::string const &url) { return url.size() > 6 && strncasecmp(url.c_str(), "udp://", 6) == 0; }

static std::string host_of(std::string const &url)
{
	lt::error_code ec;
	std::string host;
	std::tie(std::ignore, std::ignore, host, std::ignore, std::ignore) = lt::parse_url_components(url, ec);
	return ec ? std::string() : host;
}

#endif
