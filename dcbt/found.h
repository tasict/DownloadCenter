// found.h - peers found, without the NAS itself.
//
// libtorrent adds whatever DHT and trackers return to a torrent's peer list,
// the NAS's own endpoints included: DHT hands our own announce back to us, and
// trackers return the addresses we announced from (IPv4, IPv6, each
// interface) to one another, and some DHT nodes return our announce under
// another address, with our port. For the source health dc-bt counts the
// distinct endpoints found without those, so a torrent nobody else shares
// reads as such.
//
// Self is an address of the interfaces, an external address libtorrent
// learnt, or our listen port at any address. So another client behind the same
// NAT, or one with the same port (Download Center's default), is not counted
// either. That is only about the count, not about who is connected to.
//
// The plugin runs in libtorrent's network thread. It never calls a
// torrent_handle, whose calls wait for that thread: it reaches its counts
// through the torrent's userdata.
//
// It also wakes the loop when a peer comes. While nobody does, nothing about a
// torrent changes that dcd would not hear of otherwise, so nobody looks.

#ifndef DCBT_FOUND_H
#define DCBT_FOUND_H

#include <atomic>
#include <ctime>
#include <map>
#include <memory>
#include <mutex>
#include <set>
#include <vector>

#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_info.hpp>
#include <libtorrent/socket.hpp>
#include <libtorrent/torrent_handle.hpp>

#include "threads.h"

namespace lt = libtorrent;

static std::atomic<bool> stirred{false}; // a peer was connected to since this was last taken back
static std::atomic<int> connected{0};     // peers that are there now, or being connected to

struct Found
{
	std::mutex mu;
	std::set<lt::tcp::endpoint> all, dht; // distinct endpoints, any source / from DHT
	long long dht_at = 0;                 // the last DHT peer that is not us (Unix time)
};
static size_t const found_cap = 1000; // past this, nobody needs an exact count

static std::mutex self_mu;
static std::vector<lt::address> self_addrs; // interfaces and external addresses
static std::set<int> self_ports;            // our listen ports

static lt::address plain(lt::address const &a)
{
	if (a.is_v6() && a.to_v6().is_v4_mapped())
		return lt::make_address_v4(lt::v4_mapped, a.to_v6());
	return a;
}

static bool is_self(lt::tcp::endpoint const &ep)
{
	lt::address p = plain(ep.address());
	std::lock_guard<std::mutex> l(self_mu);
	if (self_ports.count(ep.port()))
		return true;
	for (auto const &x : self_addrs)
		if (x == p)
			return true;
	return false;
}

// The counts of every torrent, by the pointer its userdata carries; a
// plugin keeps its own reference, so forgetting a torrent never pulls the
// counts from under it.
static std::mutex found_mu;
static std::map<Found *, std::shared_ptr<Found>> found_reg;

// Goes with its connection.
struct Connected final : lt::peer_plugin
{
	Connected() { ++connected; }
	~Connected() override { --connected; }
};

struct FoundPlugin final : lt::torrent_plugin
{
	std::shared_ptr<Found> f;
	explicit FoundPlugin(std::shared_ptr<Found> p) : f(std::move(p)) {}
	void on_add_peer(lt::tcp::endpoint const &ep, lt::peer_source_flags_t src, lt::add_peer_flags_t flags) override
	{
		// Refused by the IP filter, or remembered from before: not found now
		if ((flags & lt::torrent_plugin::filtered) || src == lt::peer_info::resume_data || is_self(ep))
			return;
		lt::tcp::endpoint e(plain(ep.address()), ep.port());
		std::lock_guard<std::mutex> l(f->mu);
		if (f->all.size() < found_cap)
			f->all.insert(e);
		if (src & lt::peer_info::dht)
		{
			if (f->dht.size() < found_cap)
				f->dht.insert(e);
			f->dht_at = (long long)std::time(nullptr);
		}
	}

	// Somebody is there, so the numbers of the torrent can begin to move
	std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const &) override
	{
		auto peer = std::make_shared<Connected>();
		if (!stirred.exchange(true))
			wake();
		return peer;
	}
};

struct FoundSession final : lt::plugin
{
	std::shared_ptr<lt::torrent_plugin> new_torrent(lt::torrent_handle const &, lt::client_data_t ud) override
	{
		Found *p = ud.get<Found>();
		if (!p)
			return nullptr;
		std::lock_guard<std::mutex> l(found_mu);
		auto it = found_reg.find(p);
		if (it == found_reg.end())
			return nullptr;
		return std::make_shared<FoundPlugin>(it->second);
	}
};

#endif
