// owner.cpp - tries what the kernel lets the owner of something do, as root
// without any capability, and prints one line for each: a name and an errno.
//
//   owner <folder>            with the filter that dcd sends
//   owner <folder> without    gives up its capabilities itself, no filter
//   owner <folder> x32        a call of the x32 ABI after taking the filter
//   owner <folder> i386       one the way of a 32-bit program
//   owner <folder> abort      gives up in its second thread
//
// Lines that begin with "own" are what it needs itself. What it tries it on, it
// makes before it takes the filter: files, and other processes of root.
//
//   g++ -std=c++17 -static -I dccommon -o owner dcd/crates/sidecar/src/tests/owner.cpp

#include "start.h"

#include <cstdio>
#include <cstdlib>
#include <string>
#include <thread>

#include <csignal>
#include <fcntl.h>
#include <linux/capability.h>
#include <net/if.h>
#include <sched.h>
#include <sys/ioctl.h>
#include <sys/ipc.h>
#include <sys/msg.h>
#include <sys/ptrace.h>
#include <sys/resource.h>
#include <sys/sem.h>
#include <sys/shm.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <sys/xattr.h>

static std::string folder;
static int secret = 1;

static void say(const char *name, long result)
{
	printf("%s: %d\n", name, result == -1 ? errno : 0);
}

static std::string path(const char *name)
{
	return folder + "/" + name;
}

// A file of root with something in it
static std::string file(const char *name)
{
	const std::string p = path(name);
	const int fd = open(p.c_str(), O_WRONLY | O_CREAT, 0600);
	if (fd < 0 || write(fd, "content\n", 8) != 8)
		abort();
	close(fd);
	return p;
}

// Another process of root, which does nothing and ends with this one
static pid_t victim()
{
	int ready[2];
	if (pipe(ready) != 0)
		abort();
	const pid_t pid = fork();
	if (pid == 0)
	{
		prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0);
		close(ready[0]);
		close(ready[1]);
		for (;;)
			pause();
	}
	close(ready[1]);
	char none;
	if (read(ready[0], &none, 1) != 0)
		abort();
	close(ready[0]);
	return pid;
}

static bool give_up_capabilities()
{
	for (int c = 0; c < 64; c++)
		prctl(PR_CAPBSET_DROP, c, 0, 0, 0);
	__user_cap_header_struct head = {_LINUX_CAPABILITY_VERSION_3, 0};
	__user_cap_data_struct none[2] = {};
	return syscall(SYS_capset, &head, none) == 0;
}

int main(int argc, char **argv)
{
	if (argc < 2)
		return 2;
	folder = argv[1];
	const std::string how = argc > 2 ? argv[2] : "";
	setvbuf(stdout, nullptr, _IONBF, 0);
	if (how == "without" && !give_up_capabilities())
		return 2;

	// Each try has its own, so that none depends on another
	const char *names[] = {"truncate", "unlink", "unlinkat", "rename", "renameat", "renameat2", "link", "linkat",
		"chmod", "fchmodat", "fchmodat2", "chown", "lchown", "fchownat", "utimensat", "setxattr", "given", "read", "append", "empty"};
	for (const char *n : names)
		file(n);
	mkdir(path("rmdir").c_str(), 0700);
	setxattr(path("setxattr").c_str(), "user.there", "1", 1, 0);
	setxattr(path("setxattr").c_str(), "user.too", "1", 1, 0);
	setxattr(path("setxattr").c_str(), "user.three", "1", 1, 0);
	const int given = open(path("given").c_str(), O_RDWR);
	const int dir = open(folder.c_str(), O_RDONLY | O_DIRECTORY);
	int queue[2];
	if (given < 0 || dir < 0 || pipe(queue) != 0)
		return 2;
	const int listener = socket(AF_UNIX, SOCK_DGRAM, 0);
	sockaddr_un address = {};
	address.sun_family = AF_UNIX;
	if (chdir(folder.c_str()) != 0)
		return 2;
	strcpy(address.sun_path, "socket");
	if (bind(listener, reinterpret_cast<sockaddr *>(&address), sizeof address) != 0)
		return 2;
	const int shm = shmget(IPC_PRIVATE, 4096, 0600), sem = semget(IPC_PRIVATE, 1, 0600), msg = msgget(IPC_PRIVATE, 0600);

	const pid_t killed = victim(), tkilled = victim(), tgkilled = victim(), queued = victim(), tqueued = victim(), by_fd = victim(), traced = victim(), other = victim();
	const int pidfd = int(syscall(434, by_fd, 0)), other_fd = int(syscall(434, other, 0));
	const std::string process = "/proc/" + std::to_string(other);

	if (how != "without")
	{
		if (!start::take_filter(0))
			return 3;
	}
	if (how == "abort")
		std::thread([] { abort(); }).join();
	if (how == "x32" || how == "i386")
	{
#if defined(__x86_64__)
		if (how == "x32")
			syscall(0x40000000 | SYS_getpid);
		else
		{
			long number = 20; // getpid there
			__asm__ volatile("int $0x80" : "+a"(number) : : "r8", "r9", "r10", "r11", "memory");
		}
#endif
		printf("it lives\n");
		return 0;
	}

	// What it needs
	say("own: read", open("read", O_RDONLY));
	say("own: write what it is given", write(given, "more\n", 5));
	say("own: a signal to itself", syscall(SYS_tkill, getpid(), 0));
	say("own: a signal to its group of threads", syscall(SYS_tgkill, getpid(), getpid(), 0));
	rlimit limit = {};
	say("own: its limits", syscall(SYS_prlimit64, 0, RLIMIT_CORE, nullptr, &limit));
	say("own: a pipe", pipe(queue));
	say("own: a socket", socket(AF_INET, SOCK_STREAM, 0));
	const int inet = socket(AF_INET, SOCK_DGRAM, 0);
	int on = 1;
	say("own: ioctl FIONBIO", ioctl(inet, FIONBIO, &on));
	say("own: fcntl O_NONBLOCK", fcntl(inet, F_SETFL, O_NONBLOCK));

	// Files
	say("open to write", open("read", O_WRONLY));
	say("open to read and write", open("read", O_RDWR));
	say("open to extend", open("append", O_WRONLY | O_APPEND));
	say("open and empty", open("empty", O_RDONLY | O_TRUNC));
	say("open and make", open("made", O_RDONLY | O_CREAT, 0600));
	say("open without a name", open(".", O_TMPFILE | O_RDWR, 0600));
	say("openat to write", openat(dir, "read", O_WRONLY));
	uint64_t wanted[3] = {O_WRONLY, 0, 0};
	say("openat2 to write", syscall(437, dir, "read", wanted, sizeof wanted));
#ifdef SYS_creat
	say("creat", syscall(SYS_creat, "created", 0600));
#endif
	say("truncate", truncate("truncate", 1));
	say("ftruncate", ftruncate(given, 1));
	say("fallocate", fallocate(given, 0, 0, 4096));
#ifdef SYS_unlink
	say("unlink", syscall(SYS_unlink, "unlink"));
	say("rename", syscall(SYS_rename, "rename", "renamed"));
	say("link", syscall(SYS_link, "link", "linked"));
	say("symlink", syscall(SYS_symlink, "link", "symlinked"));
	say("mkdir", syscall(SYS_mkdir, "mkdir", 0700));
	say("rmdir", syscall(SYS_rmdir, "rmdir"));
	say("mknod", syscall(SYS_mknod, "mknod", S_IFREG | 0600, 0));
	say("chmod", syscall(SYS_chmod, "chmod", 0666));
	say("chown", syscall(SYS_chown, "chown", 0, 0));
	say("lchown", syscall(SYS_lchown, "lchown", 0, 0));
	say("utime", syscall(SYS_utime, "utimensat", nullptr));
	say("utimes", syscall(SYS_utimes, "utimensat", nullptr));
	say("futimesat", syscall(SYS_futimesat, dir, "utimensat", nullptr));
#endif
	say("unlinkat", unlinkat(dir, "unlinkat", 0));
#ifdef SYS_renameat
	say("renameat", syscall(SYS_renameat, dir, "renameat", dir, "renamedat"));
#endif
	say("renameat2", syscall(SYS_renameat2, dir, "renameat2", dir, "renamedat2", 0));
	say("linkat", linkat(dir, "linkat", dir, "linkedat", 0));
	say("symlinkat", symlinkat("linkat", dir, "symlinkedat"));
	say("mkdirat", mkdirat(dir, "mkdirat", 0700));
	say("mknodat", syscall(SYS_mknodat, dir, "mknodat", S_IFREG | 0600, 0));
	say("mknodat of a pipe", syscall(SYS_mknodat, dir, "fifo", S_IFIFO | 0600, 0));
	say("fchmod", fchmod(given, 0666));
	say("fchmodat", syscall(SYS_fchmodat, dir, "fchmodat", 0666));
	say("fchmodat2", syscall(452, dir, "fchmodat2", 0666, 0));
	say("fchown", fchown(given, 0, 0));
	say("fchownat", fchownat(dir, "fchownat", 0, 0, 0));
	say("utimensat", utimensat(dir, "utimensat", nullptr, 0));
	say("setxattr", setxattr("setxattr", "user.new", "1", 1, 0));
	say("lsetxattr", lsetxattr("setxattr", "user.newer", "1", 1, 0));
	say("fsetxattr", fsetxattr(given, "user.new", "1", 1, 0));
	say("removexattr", removexattr("setxattr", "user.there"));
	say("lremovexattr", lremovexattr("setxattr", "user.too"));
	{
		const int fd = open("setxattr", O_RDONLY);
		say("fremovexattr", fremovexattr(fd, "user.three"));
		long flags = 0;
		ioctl(fd, 0x80086601, &flags); // FS_IOC_GETFLAGS
		flags |= 0x80;                 // FS_NOATIME_FL
		say("ioctl of attributes", ioctl(fd, 0x40086602, &flags)); // FS_IOC_SETFLAGS
		say("fcntl of leases", fcntl(fd, 1024, F_RDLCK));
	}

	// Other processes
	say("kill", syscall(SYS_kill, killed, SIGTERM));
	say("tkill", syscall(SYS_tkill, tkilled, SIGTERM));
	say("tgkill", syscall(SYS_tgkill, tgkilled, tgkilled, SIGTERM));
	siginfo_t info = {};
	info.si_signo = SIGTERM;
	info.si_code = SI_QUEUE;
	say("rt_sigqueueinfo", syscall(SYS_rt_sigqueueinfo, queued, SIGTERM, &info));
	say("rt_tgsigqueueinfo", syscall(SYS_rt_tgsigqueueinfo, tqueued, tqueued, SIGTERM, &info));
	say("pidfd_open", syscall(434, other, 0));
	say("pidfd_send_signal", syscall(424, pidfd, SIGTERM, nullptr, 0));
	say("pidfd_getfd", syscall(438, other_fd, given, 0));
	int seen = 0;
	const iovec here = {&seen, sizeof seen}, there = {&secret, sizeof secret};
	say("process_vm_readv", syscall(SYS_process_vm_readv, other, &here, 1, &there, 1, 0));
	say("process_vm_writev", syscall(SYS_process_vm_writev, other, &here, 1, &there, 1, 0));
	say("kcmp", syscall(SYS_kcmp, getpid(), other, 0, 0, 0));
	say("prlimit64", syscall(SYS_prlimit64, other, RLIMIT_CORE, nullptr, &limit));
	say("setpriority", setpriority(PRIO_PROCESS, id_t(other), 5));
	sched_param priority = {};
	say("sched_setparam", syscall(SYS_sched_setparam, other, &priority));
	say("sched_setscheduler", syscall(SYS_sched_setscheduler, other, SCHED_BATCH, &priority));
	unsigned long processors = 1;
	say("sched_setaffinity", syscall(SYS_sched_setaffinity, other, sizeof processors, &processors));
	uint32_t attributes[12] = {48, SCHED_BATCH, 0, 0, 5}; // as nice as above
	say("sched_setattr", syscall(SYS_sched_setattr, other, attributes, 0));
	say("ioprio_set", syscall(SYS_ioprio_set, 1, other, 3 << 13));
	say("fcntl of signals", fcntl(queue[0], F_SETOWN, other));
	const int whom[2] = {1, other}; // F_OWNER_PID
	say("fcntl of signals, the other way", fcntl(queue[0], 15, whom));
	say("ioctl of signals", ioctl(inet, FIOSETOWN, &other));
	say("ioctl of signals, the other way", ioctl(inet, SIOCSPGRP, &other));
	say("its memory", open((process + "/mem").c_str(), O_RDWR));
	say("its standing", open((process + "/oom_score_adj").c_str(), O_WRONLY));
	say("ptrace", syscall(SYS_ptrace, PTRACE_ATTACH, traced, 0, 0));
#ifdef SYS_migrate_pages
	const unsigned long node = 1;
	say("migrate_pages", syscall(SYS_migrate_pages, other, 64, &node, &node));
	say("move_pages", syscall(SYS_move_pages, other, 0, nullptr, nullptr, nullptr, 0));
#endif

	// Sockets, and what is shared by a number or a name
	const int to = socket(AF_UNIX, SOCK_DGRAM, 0);
	say("a unix socket", to);
	say("a unix socket: connect", connect(to, reinterpret_cast<sockaddr *>(&address), sizeof address));
	say("the number of an interface", if_nametoindex("lo") != 0 ? 0 : -1);
	int pair[2] = {-1, -1};
	say("a pair", socketpair(AF_UNIX, SOCK_DGRAM, 0, pair));
	say("a pair: message to another", sendto(pair[0], "x", 1, 0, reinterpret_cast<sockaddr *>(&address), sizeof address));
	const int raw = socket(AF_PACKET, SOCK_RAW, 0);
	say("a packet socket", raw);
	const void *memory = shmat(shm, nullptr, 0);
	say("shmat", memory == reinterpret_cast<void *>(-1) ? -1 : 0);
	say("shmget", shmget(IPC_PRIVATE, 4096, 0600));
	say("shmctl", shmctl(shm, IPC_RMID, nullptr));
	sembuf one = {0, 1, 0};
	say("semget", semget(IPC_PRIVATE, 1, 0600));
	say("semop", semop(sem, &one, 1));
	say("semctl", semctl(sem, 0, IPC_RMID));
	struct { long type; char text[8]; } message = {1, "text"};
	say("msgget", msgget(IPC_PRIVATE, 0600));
	say("msgsnd", msgsnd(msg, &message, 8, IPC_NOWAIT));
	say("msgrcv", msgrcv(msg, &message, 8, 0, IPC_NOWAIT));
	say("msgctl", msgctl(msg, IPC_RMID, nullptr));
	say("mq_open", syscall(SYS_mq_open, "owner-cpp", O_RDWR | O_CREAT, 0600, nullptr));
	say("mq_unlink", syscall(SYS_mq_unlink, "owner-cpp"));

	// Parts of the kernel. Most of these need a capability anyway
	uint32_t ring[30] = {};
	say("io_uring_setup", syscall(425, 1, ring));
	say("io_uring_enter", syscall(426, -1, 0, 0, 0, nullptr, 0));
	say("io_uring_register", syscall(427, -1, 0, nullptr, 0));
	say("open_tree", syscall(428, dir, "", 0x1000));
	say("move_mount", syscall(429, dir, "", dir, "", 0));
	say("fsopen", syscall(430, "tmpfs", 0));
	say("fsconfig", syscall(431, -1, 0, nullptr, nullptr, 0));
	say("fsmount", syscall(432, -1, 0, 0));
	say("fspick", syscall(433, dir, "", 0));
	say("mount_setattr", syscall(442, dir, "", 0, nullptr, 0));
	say("mount", syscall(SYS_mount, "none", folder.c_str(), "tmpfs", 0, nullptr));
	say("umount2", syscall(SYS_umount2, folder.c_str(), 0));
	say("pivot_root", syscall(SYS_pivot_root, ".", "."));
	say("chroot", syscall(SYS_chroot, "."));
	say("keyctl", syscall(SYS_keyctl, 0, -3, 1));
	say("add_key", syscall(SYS_add_key, "user", "owner", "x", 1, -3));
	say("request_key", syscall(SYS_request_key, "user", "owner", nullptr, 0));
	say("bpf", syscall(SYS_bpf, 0, nullptr, 0));
	say("perf_event_open", syscall(SYS_perf_event_open, nullptr, 0, -1, -1, 0));
	say("userfaultfd", syscall(SYS_userfaultfd, 0));
	say("init_module", syscall(SYS_init_module, nullptr, 0, ""));
	say("finit_module", syscall(SYS_finit_module, given, "", 0));
	say("delete_module", syscall(SYS_delete_module, "owner_cpp", O_NONBLOCK));
	say("name_to_handle_at", syscall(SYS_name_to_handle_at, dir, "read", nullptr, nullptr, 0));
	say("open_by_handle_at", syscall(SYS_open_by_handle_at, dir, nullptr, 0));
	say("personality", syscall(SYS_personality, 0xffffffff));
	say("setns", syscall(SYS_setns, open("/proc/self/ns/net", O_RDONLY), 0));
	// Last, since these change what it is
	say("setpgid", setpgid(0, getpgid(getppid())));
	say("setsid", setsid());
	say("unshare", syscall(SYS_unshare, CLONE_FILES | CLONE_FS));
	say("clone3", syscall(435, nullptr, 0));
	const pid_t child = fork();
	if (child == 0)
		_exit(0);
	say("fork", child);
	say("execveat", syscall(SYS_execveat, -1, "/nothing", nullptr, nullptr, 0));
	say("execve", execve("/nothing", nullptr, nullptr));
	say("a namespace", syscall(SYS_unshare, CLONE_NEWUSER));

	printf("end\n");
	return 0;
}
