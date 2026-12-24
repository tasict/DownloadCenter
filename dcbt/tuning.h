// tuning.h - what the session is tuned for.

#ifndef DCBT_TUNING_H
#define DCBT_TUNING_H

#include <algorithm>
#include <cstdio>
#include <fstream>
#include <string>

#include <unistd.h>

#include <libtorrent/settings_pack.hpp>

namespace lt = libtorrent;

// Hardware is what the session is tuned for, read once at start. QNAP's
// packages are per architecture, but cores and memory vary a lot within one
// (a 2 GB ARM box and a 64 GB x86 one both run the same binary family).
struct Hardware
{
	int cores = 1;
	long long ram_mb = 0; // 0 = unknown
	// libtorrent 2.0 picks its disk back end by pointer size: memory-mapped
	// files with aio and hashing threads on 64-bit, a single-threaded posix
	// back end on 32-bit (the ARMv7 models), where every write, read and
	// piece hash runs on the network thread and none of the disk settings
	// below apply.
	bool mmap = sizeof(void *) == 8;
};

static Hardware detect_hardware()
{
	Hardware h;
	long n = sysconf(_SC_NPROCESSORS_ONLN);
	if (n > 0)
		h.cores = int(n);
	std::ifstream f("/proc/meminfo");
	std::string line;
	while (std::getline(f, line))
	{
		long long kb = 0;
		if (sscanf(line.c_str(), "MemTotal: %lld kB", &kb) == 1)
		{
			h.ram_mb = kb / 1024;
			break;
		}
	}
	return h;
}

// Tuning is the part of the session settings that follows the hardware;
// the rest stays at libtorrent's defaults or comes from dcd.
struct Tuning
{
	int hashing_threads = 1;                    // libtorrent's default
	int max_queued_disk_bytes = 1024 * 1024;    // libtorrent's default
	int checking_mem_usage = 256;               // 16 KiB blocks; libtorrent's default
};

static Tuning tuning_for(Hardware const &h)
{
	Tuning t;
	if (!h.mmap)
		return t;
	// SHA-1 of finished pieces (and of everything during a check): one
	// thread falls behind a gigabit line on small ARM cores, more threads
	// than half the cores take CPU from the network thread
	t.hashing_threads = std::max(1, std::min(4, h.cores / 2));
	// Bytes waiting to be written before peers stop being read; a larger
	// queue rides out the moments the disks are busy flushing. libtorrent's
	// high_performance_seed preset uses 7 MiB.
	long long m = h.ram_mb;
	t.max_queued_disk_bytes = (m >= 8192 ? 16 : m >= 4096 ? 8 : m >= 2048 ? 4 : m >= 1024 ? 2 : 1) * 1024 * 1024;
	// Blocks read ahead while checking (high_performance_seed: 2048)
	t.checking_mem_usage = m >= 8192 ? 2048 : m >= 4096 ? 1024 : m >= 2048 ? 512 : 256;
	return t;
}

// --- the low memory profile ---
//
// dcd decides the profile from the NAS's memory ("low" on models with 1.5 GB
// or less) and sends it with the settings. The values follow libtorrent's
// min_memory_usage() where it saves memory without breaking anything dc-bt
// relies on. Not taken from there:
//
// - its alert queue of 100: resume data would be lost
// - its one-block disk queue and send buffer: no throughput left
// - disable_os_cache: seeding would read every block from the disk
// - 5 connection attempts a second
// - its receive buffer of 64 KiB: a peer would send that much per round trip
//   and no more, 1.5 MiB/s when it is 40 ms away. The system makes this buffer
//   larger only for a peer that is fast enough to need it; a send buffer fills
//   for every peer, however slow it is.
static void apply_low_memory(lt::settings_pack &p, Tuning const &t)
{
	p.set_int(lt::settings_pack::max_peer_recv_buffer_size, 256 * 1024); // default 2 MiB
	p.set_int(lt::settings_pack::send_buffer_watermark, 128 * 1024);    // default 500 KiB
	p.set_int(lt::settings_pack::send_socket_buffer_size, 64 * 1024);   // default: the system's
	p.set_int(lt::settings_pack::max_peerlist_size, 500);            // default 3000
	p.set_int(lt::settings_pack::max_paused_peerlist_size, 50);      // default 1000
	p.set_int(lt::settings_pack::file_pool_size, 10);                // default 40
	p.set_int(lt::settings_pack::max_out_request_queue, 300);        // default 500
	p.set_int(lt::settings_pack::max_allowed_in_request_queue, 250); // default 2000
	p.set_int(lt::settings_pack::connection_speed, 10);              // default 30 a second
	// fewer partly downloaded pieces to keep track of
	p.set_int(lt::settings_pack::whole_pieces_threshold, 2);
	p.set_bool(lt::settings_pack::prioritize_partial_pieces, true);
	p.set_int(lt::settings_pack::active_checking, 1);
	p.set_int(lt::settings_pack::alert_queue_size, 2000);
	// The disk tuning of a large NAS (64-bit back end; also when the profile
	// is forced on one) at most libtorrent's defaults
	p.set_int(lt::settings_pack::max_queued_disk_bytes, std::min(t.max_queued_disk_bytes, 1024 * 1024));
	p.set_int(lt::settings_pack::checking_mem_usage, std::min(t.checking_mem_usage, 256));
}

// restore_memory_defaults puts back libtorrent's defaults of what the low
// profile changes (settings left out of a pack keep the session's values).
static void restore_memory_defaults(lt::settings_pack &p)
{
	static const int ints[] = {lt::settings_pack::max_peer_recv_buffer_size, lt::settings_pack::send_buffer_watermark,
		lt::settings_pack::send_socket_buffer_size,
		lt::settings_pack::max_peerlist_size, lt::settings_pack::max_paused_peerlist_size, lt::settings_pack::file_pool_size,
		lt::settings_pack::max_out_request_queue, lt::settings_pack::max_allowed_in_request_queue,
		lt::settings_pack::connection_speed, lt::settings_pack::whole_pieces_threshold};
	static lt::settings_pack const def = lt::default_settings();
	for (int k : ints)
		p.set_int(k, def.get_int(k));
	p.set_bool(lt::settings_pack::prioritize_partial_pieces, def.get_bool(lt::settings_pack::prioritize_partial_pieces));
}

#endif
