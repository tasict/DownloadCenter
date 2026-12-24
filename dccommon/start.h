// start.h - what dc-dl and dc-bt do before anything else.
//
// dcd starts them with as few rights as they need (dcd/crates/sidecar): another
// user, no capabilities, limits. Two things can only be done from inside:
//
//   protect_relro()  the relocated data of the program becomes read-only
//   take_filter()    the filter for system calls that dcd sends is installed
//
// Both come first in main(): before a second thread, a file or a byte from the
// network.
//
// The connection to dcd is descriptor 0, a stream socket. On it dcd sends the
// length of the filter in bytes (32 bits, little-endian; 0 when the kernel
// has no filters) and the filter, an array of struct sock_filter. The answer is
// an errno (32 bits, little-endian), 0 when it is installed. dcd then looks at
// /proc/<pid>/status itself and says nothing before it has. What follows on the
// connection is up to each program.

#ifndef DCCOMMON_START_H
#define DCCOMMON_START_H

#include <cerrno>
#include <cstdint>
#include <cstring>
#include <utility>
#include <vector>

#include <link.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <unistd.h>

namespace start {

struct segments
{
	bool any = false;
	uintptr_t from = 0, to = 0;                        // PT_GNU_RELRO
	std::vector<std::pair<uintptr_t, uintptr_t>> load; // PT_LOAD
};

inline int note_segments(struct dl_phdr_info *info, size_t, void *data)
{
	segments *s = static_cast<segments *>(data);
	for (int i = 0; i < info->dlpi_phnum; i++)
	{
		const ElfW(Phdr) &h = info->dlpi_phdr[i];
		const uintptr_t from = info->dlpi_addr + h.p_vaddr, to = from + h.p_memsz;
		if (h.p_type == PT_LOAD)
			s->load.push_back({from, to});
		else if (h.p_type == PT_GNU_RELRO)
		{
			s->any = true;
			s->from = from;
			s->to = to;
		}
	}
	return 1; // the program itself comes first, and nothing else is linked
}

// Makes what is only written while the program is loaded (the relocated tables
// of function pointers) read-only. A dynamic loader does this; a static program
// has none, and musl's start-up code leaves it out. Both ends are rounded down,
// as musl's loader does it: with large pages the last one also holds ordinary
// data. Returns what is wrong, or nullptr.
inline const char *protect_relro()
{
	segments s;
	dl_iterate_phdr(note_segments, &s);
	if (!s.any)
		return "there is no such segment";
	const uintptr_t page = static_cast<uintptr_t>(sysconf(_SC_PAGESIZE));
	const uintptr_t from = s.from / page * page, to = s.to / page * page;
	bool inside = false;
	for (const auto &l : s.load)
	{
		if (l.first <= s.from && s.from < l.second)
			inside = true;
		else if (l.first < to && from < l.second)
			return "it shares a page with another segment";
	}
	if (!inside)
		return "it is not in a loaded segment";
	if (from < to && mprotect(reinterpret_cast<void *>(from), to - from, PROT_READ) != 0)
		return strerror(errno);
	return nullptr;
}

inline bool read_all(int fd, void *to, size_t size)
{
	char *at = static_cast<char *>(to);
	while (size > 0)
	{
		const ssize_t n = read(fd, at, size);
		if (n < 0 && errno == EINTR)
			continue;
		if (n <= 0)
			return false;
		at += n;
		size -= static_cast<size_t>(n);
	}
	return true;
}

// Installs the filter dcd sends on `fd` and answers. False when there is no dcd
// at the other end, or the filter was not taken: the program has to end then.
inline bool take_filter(int fd)
{
	// dcd starts it through a descriptor, and the kernel (top, a message about
	// memory) would call it by the number of that
	prctl(PR_SET_NAME, program_invocation_short_name, 0, 0, 0);
	uint8_t head[4];
	if (!read_all(fd, head, sizeof head))
		return false;
	const uint32_t length = uint32_t(head[0]) | uint32_t(head[1]) << 8 | uint32_t(head[2]) << 16 | uint32_t(head[3]) << 24;
	int error = 0;
	if (length % sizeof(sock_filter) != 0 || length / sizeof(sock_filter) > BPF_MAXINSNS)
		error = EINVAL;
	else if (length > 0)
	{
		std::vector<sock_filter> filter(length / sizeof(sock_filter));
		if (!read_all(fd, filter.data(), length))
			return false;
		sock_fprog program = {static_cast<unsigned short>(filter.size()), filter.data()};
		if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 || prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &program, 0, 0) != 0)
			error = errno;
	}
	const uint32_t e = static_cast<uint32_t>(error);
	const uint8_t answer[4] = {uint8_t(e), uint8_t(e >> 8), uint8_t(e >> 16), uint8_t(e >> 24)};
	return send(fd, answer, sizeof answer, MSG_NOSIGNAL) == ssize_t(sizeof answer) && error == 0;
}

} // namespace start

#endif
