// dc-dl: the libcurl transfer engine of Download Center.
//
// dcd starts it with one connection, descriptor 0, and asks it for byte ranges
// of URLs. dc-dl says what the server answered, is given the file for it, and
// writes the bytes there, no faster than the rate of the task. All transfers
// run in one curl_multi loop; the writing is done in threads of its own, because
// a disk that wakes up takes seconds. Without a transfer the program sleeps, and
// it ends with the connection. See PROTOCOL.md.

#include <curl/curl.h>
#include <libssh2.h>
#include <openssl/evp.h>
#include <openssl/sha.h>
#include <openssl/ssl.h>
#include <openssl/x509.h>
#include <openssl/x509v3.h>

#include "json.hpp"
#include "copy.h"
#include "messages.h"
#include "start.h"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <limits.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/eventfd.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <condition_variable>
#include <deque>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#if defined(__x86_64__) || defined(__i386__)
#include <cpuid.h>
#endif

using json = nlohmann::json;

static const char *VERSION = "2.0";
static const uint64_t PROTOCOL = 2;
static const uint64_t MAX_NUMBER = (uint64_t(1) << 53) - 1;
static const uint64_t MAX_OFFSET = uint64_t(16) << 40; // 16 TiB
static const size_t MAX_MESSAGE = 1 << 20;
static const size_t MAX_TRANSFERS = 256;
static const size_t BLOCK = 256 * 1024;           // what is written at once
static const size_t SMALL = CURL_MAX_WRITE_SIZE;  // what every transfer has for itself
static const size_t MAX_BLOCKS = 4;               // of one transfer
static const uint64_t TICK = 100;                 // ms: shares of the rates, and the age of data
static const uint64_t PROGRESS = 200;             // ms between two messages about progress
static const size_t MAX_HEADERS = 1000, MAX_KEYS = 1000;
static const size_t MAX_HEADER_LINES = 200;   // of a response, further ones are dropped
static const size_t MAX_HEADER_LINE = 4096;   // longer ones are cut
static const size_t MAX_HEADER_BYTES = 65536; // of all of them
static const char *ALLOWED = "http,https,ftp,ftps,sftp,scp";
static const size_t MAX_CHAIN = 8;      // candidate intermediates of one transfer
static const int MAX_CHAIN_DER = 16384; // bytes of one candidate (DER)
static const size_t MAX_ISSUER_URLS = 4; // caIssuers addresses reported
static const size_t MAX_ISSUER_URL = 1024;
static const size_t MAX_PINS = 256; // addresses of one transfer
static const size_t MAX_TEXT = 512; // of an error
static const size_t MAX_KEY = 12 * 1024; // of a host, in base64

static int g_wake = -1; // an eventfd: ends the wait of the main loop
static std::string g_caFile;
static bool g_aesHW = true; // AES-GCM runs on CPU instructions (see aesGcmInHardware)

static void dlog(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static void dlog(const char *fmt, ...)
{
	char ts[32];
	time_t now = time(nullptr);
	struct tm tm;
	localtime_r(&now, &tm);
	strftime(ts, sizeof ts, "%Y/%m/%d %H:%M:%S", &tm);
	fprintf(stderr, "%s ", ts);
	va_list ap;
	va_start(ap, fmt);
	vfprintf(stderr, fmt, ap);
	va_end(ap);
	fputc('\n', stderr);
	fflush(stderr);
}

// quit ends the program where it stands. Nothing is lost by that: what was
// written is in the files, and dcd counts only what it was told.
[[noreturn]] static void quit(int status) { _exit(status); }

// broken: dcd said something that cannot be meant.
[[noreturn]] static void broken(const char *what)
{
	dlog("%s: ending", what);
	quit(1);
}

static uint64_t nowMs()
{
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return uint64_t(ts.tv_sec) * 1000 + uint64_t(ts.tv_nsec) / 1000000;
}

// clean makes a text of a server fit for a message: UTF-8, what is not replaced
// by U+FFFD, and at most `max` bytes.
static std::string clean(const std::string &s, size_t max)
{
	std::string out;
	for (size_t i = 0; i < s.size();)
	{
		const unsigned char c = (unsigned char)s[i];
		size_t n = c < 0x80 ? 1 : c >= 0xc2 && c < 0xe0 ? 2 : c >= 0xe0 && c < 0xf0 ? 3 : c >= 0xf0 && c < 0xf5 ? 4 : 0;
		bool ok = n > 0 && i + n <= s.size();
		for (size_t k = 1; ok && k < n; k++)
			ok = ((unsigned char)s[i + k] & 0xc0) == 0x80;
		if (ok && n > 2)
		{
			// Longer than need be, a surrogate, or above U+10FFFF
			const unsigned char d = (unsigned char)s[i + 1];
			ok = !(c == 0xe0 && d < 0xa0) && !(c == 0xed && d >= 0xa0) && !(c == 0xf0 && d < 0x90) && !(c == 0xf4 && d >= 0x90);
		}
		const std::string piece = ok ? s.substr(i, n) : "\xef\xbf\xbd";
		if (out.size() + piece.size() > max)
			break;
		out += piece;
		i += ok ? n : 1;
	}
	return out;
}

// --- TLS cipher order -----------------------------------------------------

// aesGcmInHardware reports whether the CPU has AES and carry-less multiply
// instructions (AES-NI and PCLMULQDQ, or the ARMv8 AES and PMULL
// extensions), which OpenSSL uses for AES-GCM. Without them (the 32-bit ARM
// models, some ARMv8 chips, older Atoms) ChaCha20-Poly1305 is several times
// faster, and a single dc-dl thread does all TLS decryption.
static bool aesGcmInHardware()
{
#if defined(__x86_64__) || defined(__i386__)
	unsigned a, b, c, d;
	if (!__get_cpuid(1, &a, &b, &c, &d))
		return true;
	return (c & bit_AES) && (c & bit_PCLMUL);
#elif defined(__aarch64__)
	unsigned long hw = getauxval(AT_HWCAP);
	return (hw & (1UL << 3)) && (hw & (1UL << 4)); // HWCAP_AES, HWCAP_PMULL
#elif defined(__arm__)
	unsigned long hw2 = getauxval(AT_HWCAP2);
	return (hw2 & (1UL << 0)) && (hw2 & (1UL << 1)); // HWCAP2_AES, HWCAP2_PMULL
#else
	return true;
#endif
}

// Without AES hardware ChaCha20-Poly1305 is offered first; the set of
// ciphers stays OpenSSL's default, only the order changes. Servers that
// follow the client's preference (most do for TLS 1.3) then pick it.
static const char *CHACHA_FIRST_TLS13 = "TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256:TLS_AES_256_GCM_SHA384";
static const char *CHACHA_FIRST_TLS12 = "DEFAULT:+AES:+CAMELLIA:+ARIA";

// --- address guard -------------------------------------------------------

static std::vector<std::string> g_ownAddrs; // the NAS's addresses (inet_ntop)
static bool g_ownKnown = false;             // and whether that is all of them
static uint64_t g_ownAt = 0;

// knowOwnAddrs reads the addresses of the NAS, at most once a minute. False when
// it cannot: nothing can be said about an address then.
static bool knowOwnAddrs()
{
	const uint64_t now = nowMs();
	if (g_ownKnown && now - g_ownAt < 60000)
		return true;
	struct ifaddrs *ifa = nullptr;
	if (getifaddrs(&ifa) != 0)
	{
		static bool said = false;
		if (!said)
			dlog("cannot learn the addresses of the NAS (%s): what must not reach them is refused", strerror(errno));
		said = true;
		g_ownKnown = false;
		return false;
	}
	g_ownAddrs.clear();
	char buf[INET6_ADDRSTRLEN];
	for (struct ifaddrs *i = ifa; i; i = i->ifa_next)
	{
		if (!i->ifa_addr)
			continue;
		if (i->ifa_addr->sa_family == AF_INET)
			inet_ntop(AF_INET, &((struct sockaddr_in *)i->ifa_addr)->sin_addr, buf, sizeof buf);
		else if (i->ifa_addr->sa_family == AF_INET6)
			inet_ntop(AF_INET6, &((struct sockaddr_in6 *)i->ifa_addr)->sin6_addr, buf, sizeof buf);
		else
			continue;
		g_ownAddrs.push_back(buf);
	}
	freeifaddrs(ifa);
	g_ownKnown = true;
	g_ownAt = now;
	return true;
}

static bool forbiddenV4(const unsigned char *b)
{
	return b[0] == 127 || b[0] == 0 || (b[0] == 169 && b[1] == 254) || b[0] >= 224;
}

// forbidden matches netutil.Forbidden in dcd: loopback, link-local,
// unspecified, multicast and the NAS's own addresses.
static bool forbidden(const struct sockaddr *sa)
{
	char buf[INET6_ADDRSTRLEN] = "";
	if (sa->sa_family == AF_INET)
	{
		const struct sockaddr_in *s4 = (const struct sockaddr_in *)sa;
		if (forbiddenV4((const unsigned char *)&s4->sin_addr))
			return true;
		inet_ntop(AF_INET, &s4->sin_addr, buf, sizeof buf);
	}
	else if (sa->sa_family == AF_INET6)
	{
		const struct sockaddr_in6 *s6 = (const struct sockaddr_in6 *)sa;
		const unsigned char *b = s6->sin6_addr.s6_addr;
		if (IN6_IS_ADDR_LOOPBACK(&s6->sin6_addr) || IN6_IS_ADDR_UNSPECIFIED(&s6->sin6_addr) ||
			IN6_IS_ADDR_LINKLOCAL(&s6->sin6_addr) || IN6_IS_ADDR_MULTICAST(&s6->sin6_addr))
			return true;
		if (IN6_IS_ADDR_V4MAPPED(&s6->sin6_addr))
		{
			if (forbiddenV4(b + 12))
				return true;
			inet_ntop(AF_INET, b + 12, buf, sizeof buf);
		}
		else
			inet_ntop(AF_INET6, &s6->sin6_addr, buf, sizeof buf);
	}
	else
		return true;
	if (!knowOwnAddrs())
		return true;
	for (const std::string &a : g_ownAddrs)
		if (a == buf)
			return true;
	return false;
}

// --- addresses named by dcd --------------------------------------------------

// Addr is an IP address without a port; an IPv4 one in its mapped form, so
// that every address has one spelling.
typedef std::array<unsigned char, 16> Addr;

static Addr mapped(const void *v4)
{
	Addr a{};
	a[10] = a[11] = 0xff;
	memcpy(&a[12], v4, 4);
	return a;
}

// addrFrom reads an address as text, without brackets or a zone.
static bool addrFrom(const std::string &s, Addr &a)
{
	unsigned char v4[4];
	if (inet_pton(AF_INET, s.c_str(), v4) == 1)
	{
		a = mapped(v4);
		return true;
	}
	return inet_pton(AF_INET6, s.c_str(), a.data()) == 1;
}

static bool addrFrom(const struct sockaddr *sa, Addr &a)
{
	if (sa->sa_family == AF_INET)
		a = mapped(&((const struct sockaddr_in *)sa)->sin_addr);
	else if (sa->sa_family == AF_INET6)
		memcpy(a.data(), &((const struct sockaddr_in6 *)sa)->sin6_addr, a.size());
	else
		return false;
	return true;
}

// addrText is the form libcurl's options take, brackets included.
static std::string addrText(const Addr &a)
{
	char buf[INET6_ADDRSTRLEN] = "";
	if (IN6_IS_ADDR_V4MAPPED((const struct in6_addr *)a.data()))
		return inet_ntop(AF_INET, &a[12], buf, sizeof buf);
	inet_ntop(AF_INET6, a.data(), buf, sizeof buf);
	return "[" + std::string(buf) + "]";
}

// pinName stands for a set of addresses inside libcurl. libcurl connects to it
// in place of the URL's host, so its connection pool, which compares the names
// connected to, never gives a pinned transfer a connection to anything else,
// and its DNS cache never mixes the answers. No URL can contain the name, and
// the system's resolver refuses it unasked.
static std::string pinName(std::vector<Addr> pins)
{
	std::sort(pins.begin(), pins.end());
	pins.erase(std::unique(pins.begin(), pins.end()), pins.end());
	unsigned char sum[SHA256_DIGEST_LENGTH];
	SHA256(pins[0].data(), pins.size() * sizeof(Addr), sum);
	std::string name = "pin!";
	char hex[3];
	for (int i = 0; i < 16; i++)
	{
		snprintf(hex, sizeof hex, "%02x", sum[i]);
		name += hex;
	}
	return name;
}

// --- certificate chains ------------------------------------------------------

// Verify belongs to one transfer and to every SSL_CTX libcurl makes for it.
// It carries the candidate intermediates dcd sends (chain) and, when the
// verification fails for want of an issuer, the certificate that lacks one
// and where its issuer can be fetched (caIssuers). An SSL_CTX may outlive
// the transfer (a pooled connection), so it holds its own reference.
struct Verify
{
	int refs = 1;
	std::vector<X509 *> extra;
	int error = X509_V_OK;             // of the last verification
	std::string needCert;              // base64 DER of the certificate without an issuer
	std::vector<std::string> needURLs; // its caIssuers addresses
	~Verify()
	{
		for (X509 *x : extra)
			X509_free(x);
	}
};

static void unref(Verify *v)
{
	if (v && --v->refs == 0)
		delete v;
}

static int g_exIdx = -1;

static void exFree(void *, void *ptr, CRYPTO_EX_DATA *, int, long, void *) { unref((Verify *)ptr); }

static std::string b64(const unsigned char *p, int n)
{
	std::string out(4 * ((n + 2) / 3) + 1, '\0');
	int m = EVP_EncodeBlock((unsigned char *)&out[0], p, n);
	out.resize(m > 0 ? m : 0);
	return out;
}

// certFrom decodes one base64 DER certificate (nullptr when it is not one).
static X509 *certFrom(const std::string &s)
{
	if (s.empty() || s.size() % 4 != 0 || s.size() > (size_t)MAX_CHAIN_DER / 3 * 4 + 4)
		return nullptr;
	std::vector<unsigned char> der(s.size() / 4 * 3 + 1);
	int n = EVP_DecodeBlock(der.data(), (const unsigned char *)s.data(), (int)s.size());
	if (n <= 0)
		return nullptr;
	const unsigned char *p = der.data();
	return d2i_X509(nullptr, &p, n);
}

// noteIssuer keeps the certificate whose issuer was not found and its
// caIssuers URIs (printable, http or https, bounded).
static void noteIssuer(Verify *v, X509 *cert)
{
	if (!cert)
		return;
	unsigned char *der = nullptr;
	int n = i2d_X509(cert, &der);
	if (n <= 0 || n > MAX_CHAIN_DER)
	{
		OPENSSL_free(der);
		return;
	}
	v->needCert = b64(der, n);
	OPENSSL_free(der);
	v->needURLs.clear();
	AUTHORITY_INFO_ACCESS *aia = (AUTHORITY_INFO_ACCESS *)X509_get_ext_d2i(cert, NID_info_access, nullptr, nullptr);
	if (!aia)
		return;
	for (int i = 0; i < sk_ACCESS_DESCRIPTION_num(aia) && v->needURLs.size() < MAX_ISSUER_URLS; i++)
	{
		ACCESS_DESCRIPTION *ad = sk_ACCESS_DESCRIPTION_value(aia, i);
		if (OBJ_obj2nid(ad->method) != NID_ad_ca_issuers || ad->location->type != GEN_URI)
			continue;
		ASN1_IA5STRING *u = ad->location->d.uniformResourceIdentifier;
		std::string s((const char *)ASN1_STRING_get0_data(u), ASN1_STRING_length(u));
		bool ok = s.size() <= MAX_ISSUER_URL && (s.compare(0, 7, "http://") == 0 || s.compare(0, 8, "https://") == 0);
		for (char ch : s)
			if (ch <= ' ' || ch > '~')
				ok = false;
		if (ok)
			v->needURLs.push_back(s);
	}
	AUTHORITY_INFO_ACCESS_free(aia);
}

// certReason names why a certificate was refused. The error is OpenSSL's. When
// the chain was fine, libcurl refused the certificate itself, for its names
// nearly always, and only its message tells.
static const char *certReason(int error, const char *message)
{
	switch (error)
	{
	case X509_V_OK:
		return strstr(message, "subject name") ? "other_host" : "other";
	case X509_V_ERR_HOSTNAME_MISMATCH:
		return "other_host";
	case X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT:
	case X509_V_ERR_UNABLE_TO_GET_ISSUER_CERT_LOCALLY:
	case X509_V_ERR_UNABLE_TO_VERIFY_LEAF_SIGNATURE:
		return "incomplete";
	case X509_V_ERR_DEPTH_ZERO_SELF_SIGNED_CERT:
	case X509_V_ERR_SELF_SIGNED_CERT_IN_CHAIN:
		return "self_signed";
	case X509_V_ERR_CERT_NOT_YET_VALID:
	case X509_V_ERR_CERT_HAS_EXPIRED:
	case X509_V_ERR_CRL_NOT_YET_VALID:
	case X509_V_ERR_CRL_HAS_EXPIRED:
		return "expired";
	default:
		return "other";
	}
}

// onVerify replaces OpenSSL's chain verification for one handshake: the
// candidates join the certificates the server sent, as untrusted ones only.
// The chain must still end at an authority of the CA file; nothing here is
// ever trusted by itself.
static int onVerify(X509_STORE_CTX *x, void *arg)
{
	Verify *v = (Verify *)arg;
	STACK_OF(X509) *peer = X509_STORE_CTX_get0_untrusted(x);
	STACK_OF(X509) *all = nullptr;
	if (!v->extra.empty())
	{
		all = peer ? sk_X509_dup(peer) : sk_X509_new_null();
		if (all)
		{
			for (X509 *e : v->extra)
				sk_X509_push(all, e);
			X509_STORE_CTX_set0_untrusted(x, all);
		}
	}
	int ok = X509_verify_cert(x);
	v->error = ok > 0 ? X509_V_OK : X509_STORE_CTX_get_error(x);
	if (all)
	{
		X509_STORE_CTX_set0_untrusted(x, peer);
		sk_X509_free(all);
	}
	if (ok <= 0)
	{
		if (strcmp(certReason(v->error, ""), "incomplete") == 0)
			noteIssuer(v, X509_STORE_CTX_get_current_cert(x));
	}
	return ok;
}

// onSslCtx runs once libcurl has set up an SSL_CTX, its CA store included.
static CURLcode onSslCtx(CURL *, void *sslctx, void *ud)
{
	SSL_CTX *ctx = (SSL_CTX *)sslctx;
	Verify *v = (Verify *)ud;
	Verify *old = (Verify *)SSL_CTX_get_ex_data(ctx, g_exIdx);
	if (old != v)
	{
		v->refs++;
		if (SSL_CTX_set_ex_data(ctx, g_exIdx, v) != 1)
		{
			v->refs--;
			return CURLE_OUT_OF_MEMORY;
		}
		unref(old);
	}
	SSL_CTX_set_cert_verify_callback(ctx, onVerify, v);
	return CURLE_OK;
}

// --- the link --------------------------------------------------------------

static messages::reader g_reader(0, MAX_MESSAGE);
static messages::writer g_writer(0, MAX_MESSAGE);

static void say(const char *kind, json body)
{
	json j = json::object();
	j[kind] = std::move(body);
	// All texts are UTF-8 already and have a limit
	if (!g_writer.put(j.dump(-1, ' ', false, json::error_handler_t::replace)))
		broken("an answer that is too large");
}

// --- buffers ---------------------------------------------------------------

struct Transfer;

// Block is data on its way to the file, in one piece of it.
struct Block
{
	std::unique_ptr<char[]> data;
	uint64_t at = 0;            // where it goes
	size_t size = 0, used = 0;  // what fits, what is there
	size_t given = 0, back = 0; // handed to the writer, and done with
	bool small = false;         // the one its transfer has for itself
	uint64_t since = 0;         // when its first byte came
};

static size_t g_budget = 0, g_held = 0; // bytes all transfers may have, and have
// Kept while there are transfers: a new one costs more than filling it
static std::vector<std::unique_ptr<char[]>> g_spare;

// --- writing ---------------------------------------------------------------

struct Job
{
	Transfer *t;
	Block *b; // nullptr: close the file, nothing more comes
	int fd;
	const char *p;
	size_t n;
	uint64_t at;
	int *failed; // the first error of the file, only used by its writer
};

struct Done
{
	Transfer *t;
	Block *b;
	size_t n, written;
	int error;
};

static std::mutex g_doneLock;
static std::vector<Done> g_done; // what the writers did since the loop looked
static bool g_woken = false;     // the loop was told
static bool g_hungry = false;    // it wants to know of every block: a transfer waits for one

// Writer is one thread. All files of a file system have the same, so that a disk
// that stands still only holds up its own files.
struct Writer
{
	std::mutex lock;
	std::condition_variable more;
	std::deque<Job> jobs;
	std::map<dev_t, size_t> files; // open ones, only used by the loop

	void give(const Job &j)
	{
		std::lock_guard<std::mutex> l(lock);
		jobs.push_back(j);
		if (jobs.size() == 1)
			more.notify_one();
	}

	void run()
	{
		std::unique_lock<std::mutex> l(lock);
		for (;;)
		{
			more.wait(l, [this] { return !jobs.empty(); });
			const Job j = jobs.front();
			jobs.pop_front();
			l.unlock();
			Done d = {j.t, j.b, j.n, 0, 0};
			if (j.b)
				d.error = write(j, d.written);
			else
				close(j.fd);
			l.lock();
			tell(d, jobs.empty());
		}
	}

	// write returns an errno. After an error nothing more is written: what
	// counts as written has no gap.
	static int write(const Job &j, size_t &written)
	{
		while (*j.failed == 0 && written < j.n)
		{
			const ssize_t n = pwrite(j.fd, j.p + written, j.n - written, (off_t)(j.at + written));
			if (n > 0)
				written += (size_t)n;
			else if (n == 0 || errno != EINTR)
				*j.failed = n == 0 ? EIO : errno;
		}
		return *j.failed;
	}

	// tell wakes the loop at the end of a batch, not for each block, unless
	// something waits for it.
	static void tell(const Done &d, bool last)
	{
		std::unique_lock<std::mutex> l(g_doneLock);
		g_done.push_back(d);
		if (g_woken || !(last || d.error || !d.b || g_hungry))
			return;
		g_woken = true;
		l.unlock();
		const uint64_t one = 1;
		ssize_t n = ::write(g_wake, &one, sizeof one);
		(void)n; // it only fails when the loop is awake already
	}
};

static std::vector<Writer *> g_writers;
static size_t g_maxWriters = 4;

static Writer *writerFor(dev_t dev)
{
	Writer *best = nullptr;
	for (Writer *w : g_writers)
	{
		if (w->files.count(dev))
			return w;
		if (!best || w->files.size() < best->files.size())
			best = w;
	}
	if (best && (best->files.empty() || g_writers.size() >= g_maxWriters))
		return best;
	Writer *w = new Writer;
	std::thread([w] { w->run(); }).detach();
	g_writers.push_back(w);
	return w;
}

// --- transfers and their rates -----------------------------------------------

// Task is what the transfers with one number share.
struct Task
{
	uint64_t rate = 0; // bytes per second, 0 = no limit
	double share = 0;  // bytes that may be written now
	uint64_t at = 0;   // when that was reckoned
	size_t transfers = 0;
	std::deque<Transfer *> turns; // those with something to write
};

struct Transfer
{
	uint64_t id = 0;
	uint64_t number = 0; // of the task
	Task *task = nullptr;

	CURL *easy = nullptr; // until nothing more is received
	struct curl_slist *hdrs = nullptr;
	struct curl_slist *connectTo = nullptr;
	struct curl_slist *resolve = nullptr;
	char err[CURL_ERROR_SIZE] = "";
	std::string url, scheme;
	bool headOnly = false;
	bool guard = false;
	bool proxied = false;
	bool blocked = false;
	std::vector<Addr> pins;   // the only addresses to connect to, when there are any
	std::string pin, host;    // the name libcurl knows them by, and the URL's
	Verify *verify = nullptr; // transfers that verify the server's certificate
	std::string keyName;      // the host, as libcurl looks its key up
	std::vector<std::pair<std::string, std::string>> hostKeys; // type and key
	json hostKey;                                              // the one that was refused

	std::vector<std::string> headers;
	size_t headerBytes = 0;
	bool headSent = false;
	int64_t length = -1; // of the body, -1 = unknown
	bool paused = false;

	Writer *writer = nullptr;
	dev_t dev = 0;
	int fd = -1;
	int failed = 0;              // see Job
	uint64_t from = 0, size = 0; // the range
	uint64_t received = 0, written = 0;
	uint64_t toldReceived = 0, toldWritten = 0;
	std::unique_ptr<char[]> small; // see Block::small
	size_t blocks = 0;             // it has, the small one included
	Block *fill = nullptr;         // the one that is being filled
	std::deque<Block *> ready;     // to be written
	size_t jobs = 0;               // the writer has
	bool inTurn = false;

	bool full = false; // the range ended before the body
	bool over = false; // nothing more is received, and `result` is why
	bool closing = false;
	json result;
};

static std::map<uint64_t, Transfer *> g_transfers;
static std::map<uint64_t, Task> g_tasks;
static CURLM *g_multi = nullptr;
static uint64_t g_last = 0;    // the number of the last transfer
static uint64_t g_resumed = 0; // the one that got a buffer last

// tickFrom is the first tick at or after a time. Whatever has a time is done at
// ticks, so that everything needs the processor at the same moments.
static uint64_t tickFrom(uint64_t ms) { return (ms + TICK - 1) / TICK * TICK; }

// portion is how much is written at once for a task: half a second at most, and
// whole blocks as soon as that is enough, so that a limit does not turn into many
// small writes.
static size_t portion(const Task &k)
{
	if (k.rate == 0 || k.rate / 2 >= BLOCK)
		return BLOCK;
	const size_t half = std::max<size_t>(k.rate / 2, 1024);
	return half > SMALL ? half / SMALL * SMALL : half;
}

static void reckon(Task &k, uint64_t now)
{
	// What was not used is kept for the next time only
	const double most = (double)portion(k) + (double)k.rate / 5;
	k.share = std::min(k.share + (double)k.rate * (double)(now - k.at) / 1000, most);
	k.at = now;
}

static void setRate(Task &k, uint64_t rate)
{
	if (rate == k.rate)
		return;
	const uint64_t now = nowMs();
	if (k.rate == 0)
	{
		k.share = (double)rate * TICK / 1000;
		k.at = now;
	}
	else
		reckon(k, now);
	k.rate = rate;
}

// nextOf is how much a task writes next.
static size_t nextOf(const Task &k);

// giveOut hands data to the writers, as much as the rate allows. The transfers of
// a task take turns, and each turn is a whole portion: what is left of a share
// waits for the next one and is not written in crumbs.
static void giveOut(Task &k)
{
	if (k.rate && !k.turns.empty())
		reckon(k, nowMs());
	while (!k.turns.empty())
	{
		Transfer *t = k.turns.front();
		Block *b = t->ready.front();
		const size_t n = nextOf(k);
		if (k.rate)
		{
			if (k.share < (double)n)
				return;
			k.share -= (double)n;
		}
		t->jobs++;
		t->writer->give({t, b, t->fd, b->data.get() + b->given, n, b->at + b->given, &t->failed});
		b->given += n;
		if (b->given == b->used)
			t->ready.pop_front();
		k.turns.pop_front();
		if (t->ready.empty())
			t->inTurn = false;
		else
			k.turns.push_back(t);
	}
}

static size_t nextOf(const Task &k)
{
	const Block *b = k.turns.front()->ready.front();
	return std::min(b->used - b->given, portion(k));
}

// blockThere: a transfer without anything has its small one, so it never waits
// for others. More than two blocks only help one that is fast.
static bool blockThere(const Transfer *t)
{
	const Task &k = *t->task;
	const uint64_t most = k.rate == 0 ? MAX_BLOCKS : std::min<uint64_t>(k.rate / k.transfers / 2 / BLOCK + 2, MAX_BLOCKS);
	return t->blocks == 0 || (t->blocks < most && g_held + BLOCK <= g_budget);
}

// newBlock is for data from `at` on; nullptr when the transfer has to wait.
static Block *newBlock(Transfer *t, uint64_t at)
{
	if (!blockThere(t))
		return nullptr;
	Block *b = new Block;
	b->at = at;
	b->small = g_held + BLOCK > g_budget;
	if (b->small)
	{
		b->size = SMALL;
		b->data = std::move(t->small);
		if (!b->data)
			b->data.reset(new char[SMALL]);
	}
	else
	{
		// To where a block of the file ends, so that the next ones are whole
		b->size = BLOCK - at % BLOCK;
		if (b->size < SMALL)
			b->size = BLOCK;
		g_held += BLOCK;
		if (g_spare.empty())
			b->data.reset(new char[BLOCK]);
		else
		{
			b->data = std::move(g_spare.back());
			g_spare.pop_back();
		}
	}
	t->blocks++;
	return b;
}

static void freeBlock(Transfer *t, Block *b)
{
	if (b->small)
		t->small = std::move(b->data);
	else
	{
		g_held -= BLOCK;
		g_spare.push_back(std::move(b->data));
	}
	t->blocks--;
	delete b;
}

// closeFill has the block that is being filled written as it is.
static void closeFill(Transfer *t)
{
	if (!t->fill)
		return;
	t->ready.push_back(t->fill);
	t->fill = nullptr;
	if (!t->inTurn)
	{
		t->inTurn = true;
		t->task->turns.push_back(t);
	}
	giveOut(*t->task);
}

// closeLast is for a transfer that has to wait for a block. When one of its own is
// with the writer it gets that back, and what is being filled can wait to become
// whole. Without one it would wait while it has a block itself.
static void closeLast(Transfer *t)
{
	if (t->fill && t->blocks == 1)
		closeFill(t);
}

// put keeps at most SMALL bytes; false when there is no room, and nothing was
// taken.
static bool put(Transfer *t, const char *p, size_t n)
{
	const size_t fits = t->fill ? std::min(t->fill->size - t->fill->used, n) : 0;
	Block *next = nullptr;
	if (fits < n)
	{
		next = newBlock(t, t->from + t->received + fits);
		if (!next)
		{
			closeLast(t);
			return false;
		}
	}
	if (fits > 0)
	{
		memcpy(t->fill->data.get() + t->fill->used, p, fits);
		t->fill->used += fits;
	}
	t->received += n;
	if (t->fill && t->fill->used == t->fill->size)
		closeFill(t);
	if (next)
	{
		memcpy(next->data.get(), p + fits, n - fits);
		next->used = n - fits;
		next->since = nowMs();
		t->fill = next;
		if (next->used == next->size)
			closeFill(t);
	}
	return true;
}

// drop forgets what is not being written yet.
static void drop(Transfer *t)
{
	if (t->fill)
		freeBlock(t, t->fill);
	t->fill = nullptr;
	if (t->inTurn)
	{
		std::deque<Transfer *> &turns = t->task->turns;
		turns.erase(std::find(turns.begin(), turns.end(), t));
		t->inTurn = false;
	}
	std::vector<Block *> left(t->ready.begin(), t->ready.end());
	t->ready.clear();
	if (t->writer)
	{
		std::lock_guard<std::mutex> l(t->writer->lock);
		std::deque<Job> &jobs = t->writer->jobs;
		for (auto j = jobs.begin(); j != jobs.end();)
		{
			if (j->t != t || !j->b)
			{
				++j;
				continue;
			}
			j->b->back += j->n;
			t->jobs--;
			if (std::find(left.begin(), left.end(), j->b) == left.end())
				left.push_back(j->b);
			j = jobs.erase(j);
		}
	}
	for (Block *b : left)
	{
		b->used = b->given; // the rest of it goes nowhere
		if (b->back == b->given)
			freeBlock(t, b);
	}
}

static void dropEasy(Transfer *t)
{
	if (t->easy)
	{
		curl_multi_remove_handle(g_multi, t->easy);
		curl_easy_cleanup(t->easy);
		t->easy = nullptr;
	}
	t->paused = false;
}

// only is an object with one member. Written as a list it could be an array.
static json only(const char *name, json value)
{
	json j = json::object();
	j[name] = std::move(value);
	return j;
}

static void sayEnd(uint64_t id, uint64_t received, uint64_t written, const json &result)
{
	say("end", {{"id", id}, {"received", received}, {"written", written}, {"result", result}});
}

// settle ends a transfer once everything it received is written: first the file
// is closed, then dcd hears of it. The transfer may be gone afterwards.
static void settle(Transfer *t)
{
	if (!t->over || t->jobs > 0 || t->fill || !t->ready.empty())
		return;
	if (t->fd >= 0 && !t->closing)
	{
		// By the writer: closing can mean writing
		t->closing = true;
		t->jobs++;
		t->writer->give({t, nullptr, t->fd, nullptr, 0, 0, &t->failed});
		return;
	}
	if (t->writer && --t->writer->files[t->dev] == 0)
		t->writer->files.erase(t->dev);
	sayEnd(t->id, t->received, t->written, t->result);
	curl_slist_free_all(t->hdrs);
	curl_slist_free_all(t->connectTo);
	curl_slist_free_all(t->resolve);
	unref(t->verify);
	if (--t->task->transfers == 0)
		g_tasks.erase(t->number);
	g_transfers.erase(t->id);
	delete t;
	if (g_transfers.empty())
		std::vector<std::unique_ptr<char[]>>().swap(g_spare);
}

// endWith is the end of what is received. What is there is still written.
static void endWith(Transfer *t, json result)
{
	dropEasy(t);
	t->over = true;
	t->result = std::move(result);
	closeFill(t);
	settle(t);
}

// stop ends a transfer where it is.
static void stop(Transfer *t, json result)
{
	dropEasy(t);
	drop(t);
	t->over = true;
	t->result = std::move(result);
	settle(t);
}

// takeDone deals with what the writers did.
static void takeDone()
{
	uint64_t n;
	while (read(g_wake, &n, sizeof n) > 0)
		;
	std::vector<Done> done;
	{
		std::lock_guard<std::mutex> l(g_doneLock);
		done.swap(g_done);
		g_woken = false;
	}
	for (const Done &d : done)
	{
		Transfer *t = d.t;
		t->jobs--;
		t->written += d.written;
		if (d.b)
		{
			d.b->back += d.n;
			if (d.b->given == d.b->used && d.b->back == d.b->given)
				freeBlock(t, d.b);
		}
		else
			t->fd = -1;
		if (d.error && !(t->result.is_object() && t->result.contains("write")))
			stop(t, only("write", d.error));
		else
			settle(t);
	}
}

// --- libcurl callbacks -----------------------------------------------------

static bool isHttp(const Transfer *t) { return t->scheme == "http" || t->scheme == "https"; }
static bool isFtp(const Transfer *t) { return t->scheme == "ftp" || t->scheme == "ftps"; }
static bool isSsh(const Transfer *t) { return t->scheme == "sftp" || t->scheme == "scp"; }

static void sendHead(Transfer *t)
{
	if (t->headSent)
		return;
	t->headSent = true;
	long status = 0;
	curl_off_t length = -1, filetime = -1;
	curl_easy_getinfo(t->easy, CURLINFO_RESPONSE_CODE, &status);
	curl_easy_getinfo(t->easy, CURLINFO_CONTENT_LENGTH_DOWNLOAD_T, &length);
	curl_easy_getinfo(t->easy, CURLINFO_FILETIME_T, &filetime);
	t->length = length;
	json head = {{"id", t->id}, {"status", std::min(std::max(status, 0L), 999L)}, {"headers", t->headers}, {"length", nullptr}, {"time", nullptr}};
	if (length >= 0)
		head["length"] = std::min<uint64_t>((uint64_t)length, MAX_NUMBER);
	if (filetime >= 0)
		head["time"] = std::min<uint64_t>((uint64_t)filetime, MAX_NUMBER);
	say("head", head);
}

// keepLine keeps a header line, within what dcd reads.
static void keepLine(Transfer *t, std::string line)
{
	while (!line.empty() && (line.back() == '\r' || line.back() == '\n'))
		line.pop_back();
	line = clean(line, MAX_HEADER_LINE);
	if (line.empty() || t->headers.size() >= MAX_HEADER_LINES || t->headerBytes + line.size() > MAX_HEADER_BYTES)
		return;
	t->headerBytes += line.size();
	t->headers.push_back(line);
}

static size_t onWrite(char *p, size_t size, size_t n, void *ud)
{
	Transfer *t = (Transfer *)ud;
	const size_t len = size * n;
	if (t->headOnly)
	{
		// What libcurl says about a file of an FTP server looks like headers
		// and comes here as well
		keepLine(t, std::string(p, len));
		return len;
	}
	if (len == 0)
		return 0; // an empty body has nothing to wait for
	if (len > SMALL)
		return CURL_WRITEFUNC_ERROR; // libcurl never gives more, and a block may have no room for it
	sendHead(t);
	if (t->fd < 0)
	{
		// Whether this is the file, dcd says
		t->paused = true;
		return CURL_WRITEFUNC_PAUSE;
	}
	const size_t k = (size_t)std::min<uint64_t>(len, t->size - t->received);
	if (k > 0 && !put(t, p, k))
	{
		t->paused = true;
		return CURL_WRITEFUNC_PAUSE;
	}
	// When the body ends with the range, libcurl may keep the connection
	if (t->received == t->size && (k < len || t->length < 0 || (uint64_t)t->length > t->received))
	{
		t->full = true;
		return 0;
	}
	return len;
}

static size_t onHeader(char *p, size_t size, size_t n, void *ud)
{
	Transfer *t = (Transfer *)ud;
	const std::string line(p, size * n);
	// A new response (100-continue, a proxy's answer): keep only the last one
	if (line.compare(0, 5, "HTTP/") == 0)
	{
		t->headers.clear();
		t->headerBytes = 0;
	}
	// Otherwise these are what the FTP server says, whatever it likes
	if (!t->headOnly || isHttp(t))
		keepLine(t, line);
	return size * n;
}

// allowed says whether a transfer may use a connection to this address: with
// the guard not one of the NAS, and one of those dcd named if it named any. That
// libcurl only gets there is seen to in pinTo(); this is what it rests on.
static bool allowed(Transfer *t, const struct sockaddr *sa)
{
	if (t->proxied)
		return true; // the address is the proxy's
	if (t->guard && forbidden(sa))
		return false;
	Addr a;
	return t->pins.empty() || (addrFrom(sa, a) && std::find(t->pins.begin(), t->pins.end(), a) != t->pins.end());
}

static curl_socket_t onOpenSocket(void *ud, curlsocktype, struct curl_sockaddr *a)
{
	Transfer *t = (Transfer *)ud;
	if (!allowed(t, &a->addr))
	{
		t->blocked = true;
		return CURL_SOCKET_BAD;
	}
	return socket(a->family, a->socktype, a->protocol);
}

// onPrereq runs before every request, on a new connection or one kept from
// an earlier transfer (which onOpenSocket never saw): the address it is
// connected to is checked again.
static int onPrereq(void *ud, char *ip, char *, int, int)
{
	Transfer *t = (Transfer *)ud;
	if (t->proxied || (!t->guard && t->pins.empty()))
		return CURL_PREREQFUNC_OK;
	struct sockaddr_storage ss;
	memset(&ss, 0, sizeof ss);
	struct sockaddr_in *s4 = (struct sockaddr_in *)&ss;
	struct sockaddr_in6 *s6 = (struct sockaddr_in6 *)&ss;
	if (ip && inet_pton(AF_INET, ip, &s4->sin_addr) == 1)
		s4->sin_family = AF_INET;
	else if (ip && inet_pton(AF_INET6, ip, &s6->sin6_addr) == 1)
		s6->sin6_family = AF_INET6;
	if (ss.ss_family == 0 || !allowed(t, (struct sockaddr *)&ss))
	{
		t->blocked = true;
		return CURL_PREREQFUNC_ABORT;
	}
	return CURL_PREREQFUNC_OK;
}

// --- host keys ---------------------------------------------------------------

// dcd keeps the known keys, and sends those of the host with each transfer.
// libcurl only takes them from a file, whose name it hands to libssh2 and uses for
// nothing else. So the program is linked with this function in place of libssh2's
// (--wrap), and the name is the number of the transfer.
extern "C" int __wrap_libssh2_knownhost_readfile(LIBSSH2_KNOWNHOSTS *hosts, const char *name, int)
{
	static const std::map<std::string, int> TYPES = {
		{"ssh-rsa", LIBSSH2_KNOWNHOST_KEY_SSHRSA},
		{"ssh-dss", LIBSSH2_KNOWNHOST_KEY_SSHDSS},
		{"ecdsa-sha2-nistp256", LIBSSH2_KNOWNHOST_KEY_ECDSA_256},
		{"ecdsa-sha2-nistp384", LIBSSH2_KNOWNHOST_KEY_ECDSA_384},
		{"ecdsa-sha2-nistp521", LIBSSH2_KNOWNHOST_KEY_ECDSA_521},
		{"ssh-ed25519", LIBSSH2_KNOWNHOST_KEY_ED25519},
	};
	const auto t = g_transfers.find(strtoull(name, nullptr, 10));
	if (t == g_transfers.end())
		return LIBSSH2_ERROR_FILE;
	int added = 0;
	for (const auto &key : t->second->hostKeys)
	{
		const auto type = TYPES.find(key.first);
		const int bits = type != TYPES.end() ? type->second : LIBSSH2_KNOWNHOST_KEY_UNKNOWN;
		// Without a port the name counts for every one
		if (libssh2_knownhost_addc(hosts, t->second->keyName.c_str(), nullptr, key.second.c_str(), key.second.size(), nullptr, 0,
								   LIBSSH2_KNOWNHOST_TYPE_PLAIN | LIBSSH2_KNOWNHOST_KEYENC_BASE64 | bits, nullptr) == 0)
			added++;
	}
	return added;
}

// onHostKey only accepts a key dcd sent. Any answer but these two would have
// libcurl write a file.
static int onHostKey(CURL *, const struct curl_khkey *, const struct curl_khkey *found, enum curl_khmatch m, void *ud)
{
	Transfer *t = (Transfer *)ud;
	if (m == CURLKHMATCH_OK)
		return CURLKHSTAT_FINE;
	// The key begins with the length and the name of its type
	const unsigned char *p = (const unsigned char *)found->key;
	const size_t n = found->len;
	size_t type = n >= 4 ? (size_t)p[0] << 24 | (size_t)p[1] << 16 | (size_t)p[2] << 8 | p[3] : 0;
	if (type > 0 && type <= 32 && type <= n - 4 && (n + 2) / 3 * 4 <= MAX_KEY)
		t->hostKey = {{"known", m == CURLKHMATCH_MISMATCH}, {"name", clean(t->keyName, 1024)}, {"type", clean(std::string((const char *)p + 4, type), 32)}, {"key", b64(p, (int)n)}};
	return CURLKHSTAT_REJECT;
}

// --- the messages of dcd -----------------------------------------------------

static bool number(const json &j, uint64_t max, uint64_t &to)
{
	if (!j.is_number_unsigned() || j.get<uint64_t>() > max)
		return false;
	to = j.get<uint64_t>();
	return true;
}

// text: libcurl's options end at a NUL, so there is none.
static bool text(const json &j, std::string &to)
{
	if (!j.is_string())
		return false;
	to = j.get<std::string>();
	return to.find('\0') == std::string::npos;
}

static bool texts(const json &j, size_t max, std::vector<std::string> &to)
{
	if (!j.is_array() || j.size() > max)
		return false;
	to.resize(j.size());
	for (size_t i = 0; i < to.size(); i++)
		if (!text(j[i], to[i]))
			return false;
	return true;
}

static bool flag(const json &j, bool &to)
{
	if (!j.is_boolean())
		return false;
	to = j.get<bool>();
	return true;
}

// has: an object with just these members.
static bool has(const json &j, std::initializer_list<const char *> names)
{
	if (!j.is_object() || j.size() != names.size())
		return false;
	for (const char *name : names)
		if (!j.contains(name))
			return false;
	return true;
}

static std::string schemeOf(const std::string &url)
{
	size_t p = url.find("://");
	std::string s = p == std::string::npos ? "" : url.substr(0, p);
	for (char &ch : s)
		ch = (char)tolower((unsigned char)ch);
	return s;
}

static bool isAllowed(const std::string &scheme)
{
	return !scheme.empty() && ("," + std::string(ALLOWED) + ",").find("," + scheme + ",") != std::string::npos;
}

// hostPort takes host and port out of a URL, as libcurl reads it.
static bool hostPort(const std::string &url, std::string &host, std::string &port)
{
	CURLU *u = curl_url();
	char *h = nullptr, *p = nullptr;
	bool ok = u && curl_url_set(u, CURLUPART_URL, url.c_str(), 0) == CURLUE_OK && curl_url_get(u, CURLUPART_HOST, &h, 0) == CURLUE_OK &&
			  curl_url_get(u, CURLUPART_PORT, &p, CURLU_DEFAULT_PORT) == CURLUE_OK;
	if (ok)
	{
		host = h;
		port = p;
	}
	curl_free(h);
	curl_free(p);
	curl_url_cleanup(u);
	return ok;
}

// addrPortOK: "1.2.3.4:80" or "[2001:db8::1]:80".
static bool addrPortOK(const std::string &s)
{
	size_t colon = s.rfind(':');
	if (colon == std::string::npos)
		return false;
	std::string host = s.substr(0, colon), port = s.substr(colon + 1);
	bool v6 = host.size() > 2 && host.front() == '[' && host.back() == ']';
	if (v6)
		host = host.substr(1, host.size() - 2);
	Addr a;
	if (!addrFrom(host, a) || v6 != (host.find(':') != std::string::npos))
		return false;
	if (port.empty() || port.size() > 5 || port.find_first_not_of("0123456789") != std::string::npos)
		return false;
	int n = atoi(port.c_str());
	return n > 0 && n <= 65535;
}

// What a start says, besides what the transfer keeps.
struct Start
{
	uint64_t rate = 0;
	bool skipCert = false, ranged = false;
	uint64_t from = 0, to = 0; // to 0: to the end
	std::vector<std::string> headers, chain, keys, addresses;
	std::string ua, user, password, proxy, tunnel;
	bool login = false;
};

// pinTo makes a transfer connect to the addresses dcd named and to nothing
// else. Neither libcurl nor the system looks the name of the URL up, and
// everything else (Host, SNI, the name in the certificate, that of the host key)
// stays the URL's.
static void pinTo(Transfer *t, const std::string &port, const std::string &via)
{
	std::string list;
	for (const Addr &a : t->pins)
		list += (list.empty() ? "" : ",") + addrText(a);
	if (isFtp(t) && via.empty())
	{
		// The second connection of FTP goes to the address the first one
		// found, which libcurl only does without a name in between. So the
		// addresses are given for the URL's name, and the connection is kept
		// apart by hand
		t->resolve = curl_slist_append(t->resolve, ("+" + t->host + ":" + port + ":" + list).c_str());
		curl_easy_setopt(t->easy, CURLOPT_FRESH_CONNECT, 1L);
		curl_easy_setopt(t->easy, CURLOPT_FORBID_REUSE, 1L);
	}
	else if (isFtp(t) || via == "socks5h")
	{
		// The proxy is given what is written here, for both connections of
		// FTP too, so it has to be an address
		t->connectTo = curl_slist_append(t->connectTo, ("::" + addrText(t->pins[0]) + ":").c_str());
	}
	else
	{
		t->pin = pinName(t->pins);
		t->connectTo = curl_slist_append(t->connectTo, ("::" + t->pin + ":").c_str());
		t->resolve = curl_slist_append(t->resolve, ("+" + t->pin + ":" + port + ":" + list).c_str());
	}
}

static bool readRange(const json &j, const Transfer *t, Start &s)
{
	if (j.is_null())
		return true;
	s.ranged = true;
	if (!has(j, {"from", "to"}) || t->scheme == "scp" || !number(j["from"], MAX_OFFSET, s.from))
		return false;
	return j["to"].is_null() || (number(j["to"], MAX_OFFSET, s.to) && s.to > s.from);
}

static bool readConnect(const json &j, Transfer *t, Start &s)
{
	const std::string via = schemeOf(s.proxy);
	if (j.is_string())
		return j == "any";
	if (has(j, {"tunnel"}))
		return text(j["tunnel"], s.tunnel) && via == "http" && addrPortOK(s.tunnel);
	if (!has(j, {"addresses"}) || via == "http" || !texts(j["addresses"], MAX_PINS, s.addresses) || s.addresses.empty())
		return false;
	for (const std::string &one : s.addresses)
	{
		Addr a;
		if (!addrFrom(one, a))
			return false;
		t->pins.push_back(a);
	}
	return true;
}

static bool readKeys(const json &j, Transfer *t, Start &s)
{
	if (!texts(j, MAX_KEYS, s.keys))
		return false;
	for (const std::string &line : s.keys)
	{
		const size_t space = line.find(' ');
		if (space == std::string::npos || space == 0 || space + 1 == line.size())
			return false;
		const std::string key = line.substr(space + 1);
		if (key.find_first_not_of("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=") != std::string::npos)
			return false;
		t->hostKeys.push_back({line.substr(0, space), key});
	}
	return true;
}

static bool readChain(const json &j, Transfer *t, Start &s)
{
	if (!texts(j, MAX_CHAIN, s.chain))
		return false;
	for (const std::string &item : s.chain)
	{
		X509 *x = certFrom(item);
		if (!x)
			return false;
		t->verify->extra.push_back(x);
	}
	return true;
}

// readStart takes all of a start but its number, and names the first field that
// is missing, of another type, not allowed or not known. Nothing is left out: a
// transfer without its guard or its addresses would go where it must not.
static std::string readStart(const json &j, Transfer *t, Start &s)
{
	const struct
	{
		const char *name;
		std::function<bool(const json &)> read;
	} FIELDS[] = {
		{"task", [&](const json &v) { return number(v, MAX_NUMBER, t->number); }},
		{"rate", [&](const json &v) { return number(v, MAX_NUMBER, s.rate); }},
		{"url", [&](const json &v) {
			 std::string host, port;
			 t->scheme = text(v, t->url) ? schemeOf(t->url) : "";
			 return isAllowed(t->scheme) && hostPort(t->url, host, port);
		 }},
		{"head", [&](const json &v) { return flag(v, t->headOnly); }},
		{"range", [&](const json &v) { return readRange(v, t, s); }},
		{"headers", [&](const json &v) {
			 if (!texts(v, MAX_HEADERS, s.headers))
				 return false;
			 for (const std::string &line : s.headers)
				 if (line.find_first_of("\r\n") != std::string::npos)
					 return false;
			 return true;
		 }},
		{"ua", [&](const json &v) { return text(v, s.ua) && !s.ua.empty() && s.ua.find_first_of("\r\n") == std::string::npos; }},
		{"login", [&](const json &v) {
			 s.login = !v.is_null();
			 return !s.login || (has(v, {"user", "password"}) && text(v["user"], s.user) && text(v["password"], s.password));
		 }},
		{"proxy", [&](const json &v) {
			 t->proxied = !v.is_null();
			 if (!t->proxied)
				 return true;
			 const std::string via = text(v, s.proxy) ? schemeOf(s.proxy) : "";
			 return via == "http" || via == "socks5" || via == "socks5h";
		 }},
		{"connect", [&](const json &v) { return readConnect(v, t, s); }},
		{"guard", [&](const json &v) { return flag(v, t->guard); }},
		{"chain", [&](const json &v) { return readChain(v, t, s); }},
		{"skip_cert_check", [&](const json &v) { return flag(v, s.skipCert); }},
		{"host_keys", [&](const json &v) { return readKeys(v, t, s); }},
	};
	size_t known = 1; // the number
	for (const auto &f : FIELDS)
	{
		const auto v = j.find(f.name);
		if (v == j.end() || !f.read(*v))
			return f.name;
		known++;
	}
	if (j.size() == known)
		return "";
	for (const auto &item : j.items())
		if (item.key() != "id" && std::none_of(std::begin(FIELDS), std::end(FIELDS), [&](const auto &f) { return item.key() == f.name; }))
			return clean(item.key(), 32);
	return "";
}

// setUp tells libcurl all of a transfer.
static void setUp(Transfer *t, const Start &s)
{
	CURL *e = t->easy;
	std::string port;
	hostPort(t->url, t->host, port);
	// libcurl looks for the key of an IPv6 address without its brackets
	const bool v6 = t->host.size() > 2 && t->host.front() == '[';
	t->keyName = v6 ? t->host.substr(1, t->host.size() - 2) : t->host;
	if (!t->pins.empty())
		pinTo(t, port, schemeOf(s.proxy));
	else if (!s.tunnel.empty()) // libcurl then opens a tunnel, also for http
		t->connectTo = curl_slist_append(t->connectTo, ("::" + s.tunnel).c_str());
	if (t->connectTo)
		curl_easy_setopt(e, CURLOPT_CONNECT_TO, t->connectTo);
	if (t->resolve)
		curl_easy_setopt(e, CURLOPT_RESOLVE, t->resolve);

	curl_easy_setopt(e, CURLOPT_URL, t->url.c_str());
	curl_easy_setopt(e, CURLOPT_PRIVATE, t);
	curl_easy_setopt(e, CURLOPT_ERRORBUFFER, t->err);
	curl_easy_setopt(e, CURLOPT_NOSIGNAL, 1L);
	curl_easy_setopt(e, CURLOPT_PROTOCOLS_STR, ALLOWED);
	curl_easy_setopt(e, CURLOPT_WRITEFUNCTION, onWrite);
	curl_easy_setopt(e, CURLOPT_WRITEDATA, t);
	curl_easy_setopt(e, CURLOPT_HEADERFUNCTION, onHeader);
	curl_easy_setopt(e, CURLOPT_HEADERDATA, t);
	curl_easy_setopt(e, CURLOPT_OPENSOCKETFUNCTION, onOpenSocket);
	curl_easy_setopt(e, CURLOPT_OPENSOCKETDATA, t);
	curl_easy_setopt(e, CURLOPT_PREREQFUNCTION, onPrereq);
	curl_easy_setopt(e, CURLOPT_PREREQDATA, t);
	curl_easy_setopt(e, CURLOPT_CONNECTTIMEOUT, 30L);
	curl_easy_setopt(e, CURLOPT_TCP_KEEPALIVE, 1L);
	curl_easy_setopt(e, CURLOPT_BUFFERSIZE, 65536L);
	curl_easy_setopt(e, CURLOPT_FILETIME, 1L);
	if (!g_aesHW)
	{
		curl_easy_setopt(e, CURLOPT_TLS13_CIPHERS, CHACHA_FIRST_TLS13);
		curl_easy_setopt(e, CURLOPT_SSL_CIPHER_LIST, CHACHA_FIRST_TLS12);
	}
	// Never pick up proxies from the environment
	curl_easy_setopt(e, CURLOPT_PROXY, s.proxy.c_str());
	curl_easy_setopt(e, CURLOPT_NOPROXY, "");
	if (!g_caFile.empty())
		curl_easy_setopt(e, CURLOPT_CAINFO, g_caFile.c_str());
	if (s.skipCert)
	{
		// The task skips the certificate check. libcurl keeps such
		// connections and TLS sessions apart from verifying ones: the
		// verify flags are part of its connection match and session key
		curl_easy_setopt(e, CURLOPT_SSL_VERIFYPEER, 0L);
		curl_easy_setopt(e, CURLOPT_SSL_VERIFYHOST, 0L);
	}
	else if (!isSsh(t))
	{
		curl_easy_setopt(e, CURLOPT_SSL_CTX_FUNCTION, onSslCtx);
		curl_easy_setopt(e, CURLOPT_SSL_CTX_DATA, t->verify);
	}
	curl_easy_setopt(e, CURLOPT_USERAGENT, s.ua.c_str());
	if (t->headOnly)
		curl_easy_setopt(e, CURLOPT_NOBODY, 1L);
	if (s.ranged)
		curl_easy_setopt(e, CURLOPT_RANGE, (std::to_string(s.from) + "-" + (s.to ? std::to_string(s.to - 1) : "")).c_str());
	if (s.login)
	{
		curl_easy_setopt(e, CURLOPT_USERNAME, s.user.c_str());
		curl_easy_setopt(e, CURLOPT_PASSWORD, s.password.c_str());
	}
	if (isHttp(t))
	{
		// Credentials go out at once: no 401 round trip per range
		curl_easy_setopt(e, CURLOPT_HTTPAUTH, (long)CURLAUTH_BASIC);
		for (const std::string &line : s.headers)
			t->hdrs = curl_slist_append(t->hdrs, line.c_str());
		if (t->hdrs)
			curl_easy_setopt(e, CURLOPT_HTTPHEADER, t->hdrs);
	}
	if (isFtp(t))
		curl_easy_setopt(e, CURLOPT_FTP_SKIP_PASV_IP, 1L);
	if (isSsh(t))
	{
		curl_easy_setopt(e, CURLOPT_SSH_AUTH_TYPES, (long)(CURLSSH_AUTH_PASSWORD | CURLSSH_AUTH_KEYBOARD));
		curl_easy_setopt(e, CURLOPT_SSH_KNOWNHOSTS, std::to_string(t->id).c_str());
		curl_easy_setopt(e, CURLOPT_SSH_KEYFUNCTION, onHostKey);
		curl_easy_setopt(e, CURLOPT_SSH_KEYDATA, t);
	}
}

static json curlError(int code, const std::string &message, long tunnel)
{
	return only("curl", {{"code", code}, {"text", clean(message, MAX_TEXT)}, {"connect_status", std::min(std::max(tunnel, 0L), 999L)}});
}

static void onStart(const json &j)
{
	uint64_t id;
	if (!j.is_object() || !j.contains("id") || !number(j["id"], MAX_NUMBER, id) || id <= g_last)
		broken("a transfer without a number of its own");
	if (g_transfers.size() >= MAX_TRANSFERS)
		broken("too many transfers");
	g_last = id;
	std::unique_ptr<Transfer> made(new Transfer);
	Transfer *t = made.get();
	t->id = id;
	t->verify = new Verify;
	Start s;
	const std::string wrong = readStart(j, t, s);
	json result;
	if (!wrong.empty())
		result = only("field", wrong);
	else if (!(t->easy = curl_easy_init()))
		result = curlError(CURLE_OUT_OF_MEMORY, "out of memory", 0);
	if (!result.is_null())
	{
		unref(t->verify);
		sayEnd(id, 0, 0, result);
		return;
	}
	g_transfers[id] = made.release();
	t->task = &g_tasks[t->number];
	t->task->transfers++;
	setRate(*t->task, s.rate);
	giveOut(*t->task);
	setUp(t, s);
	if (curl_multi_add_handle(g_multi, t->easy) != CURLM_OK)
	{
		curl_easy_cleanup(t->easy);
		t->easy = nullptr;
		endWith(t, curlError(CURLE_BAD_FUNCTION_ARGUMENT, "cannot start the transfer", 0));
	}
}

// find is the transfer a message is about; nullptr when it has ended, for then the
// two crossed.
static Transfer *find(const json &j)
{
	uint64_t id;
	if (!number(j["id"], MAX_NUMBER, id) || id == 0 || id > g_last)
		broken("a message about a transfer that never was");
	const auto t = g_transfers.find(id);
	return t != g_transfers.end() ? t->second : nullptr;
}

static void resume(Transfer *t);

static bool isCancelled(const Transfer *t) { return t->result == "cancelled"; }

static void onFile(const json &j, int fd)
{
	uint64_t from, to;
	if (!has(j, {"id", "from", "to"}) || !number(j["from"], MAX_OFFSET, from) || !number(j["to"], MAX_OFFSET, to) || to <= from)
		broken("a file without a range");
	Transfer *t = find(j);
	if (!t)
	{
		close(fd);
		return;
	}
	if (!t->headSent || t->writer)
		broken("a file nobody asked for");
	struct stat st;
	const int how = fcntl(fd, F_GETFL);
	int error = 0;
	if (how < 0 || fstat(fd, &st) != 0)
		error = errno;
	else if ((how & O_ACCMODE) != O_WRONLY || (how & O_APPEND)) // pwrite would append
		error = EBADF;
	else if (!S_ISREG(st.st_mode))
		error = EINVAL;
	if (error)
	{
		close(fd);
		stop(t, only("write", error));
		return;
	}
	t->from = from;
	t->size = to - from;
	t->dev = st.st_dev;
	t->writer = writerFor(st.st_dev);
	t->writer->files[st.st_dev]++;
	t->fd = fd;
	resume(t);
}

static void onShorten(const json &j)
{
	uint64_t to;
	if (!has(j, {"id", "to"}) || !number(j["to"], MAX_OFFSET, to))
		broken("a range without an end");
	Transfer *t = find(j);
	if (!t || isCancelled(t))
		return;
	if (!t->writer || to <= t->from || to >= t->from + t->size)
		broken("a range that cannot be shortened like this");
	// What was received is not given back: the range stays as it is then
	if (to - t->from >= t->received)
		t->size = to - t->from;
	say("shortened", {{"id", t->id}, {"to", t->from + t->size}});
	if (!t->over && t->received == t->size)
		endWith(t, "done");
}

static void onRate(const json &j)
{
	uint64_t task, rate;
	if (!has(j, {"task", "rate"}) || !number(j["task"], MAX_NUMBER, task) || !number(j["rate"], MAX_NUMBER, rate))
		broken("a rate for nothing");
	const auto k = g_tasks.find(task);
	if (k == g_tasks.end())
		return;
	setRate(k->second, rate);
	giveOut(k->second);
}

static void onCancel(const json &j)
{
	if (!has(j, {"id"}))
		broken("nothing to cancel");
	Transfer *t = find(j);
	// One that is only being closed is over with what it came to
	if (t && !t->closing && !isCancelled(t))
		stop(t, "cancelled");
}

static void onPing(const json &j)
{
	uint64_t n;
	if (!has(j, {"number"}) || !number(j["number"], MAX_NUMBER, n))
		broken("a question without a number");
	say("pong", {{"number", n}});
}

// --- the end of a transfer ---------------------------------------------------

static void finish(Transfer *t, CURLcode res)
{
	if (res == CURLE_OK)
		sendHead(t);
	std::string msg = t->err[0] ? t->err : curl_easy_strerror(res);
	// libcurl names what it connects to. The message is to be the one of a
	// transfer without pins
	if (!t->pin.empty())
	{
		const std::string via = " via " + t->pin + ":";
		size_t at = msg.find(via);
		if (at != std::string::npos)
			msg.erase(at, msg.find_first_not_of("0123456789", at + via.size()) - at);
		for (at = 0; (at = msg.find(t->pin, at)) != std::string::npos; at += t->host.size())
			msg.replace(at, t->pin.size(), t->host);
	}
	long tunnel = 0;
	curl_easy_getinfo(t->easy, CURLINFO_HTTP_CONNECTCODE, &tunnel);
	json result;
	if (res == CURLE_OK || t->full)
		result = "done";
	else if (t->blocked)
		result = "blocked";
	else if (!t->hostKey.is_null())
		result = only("host_key", t->hostKey);
	else if (res == CURLE_PEER_FAILED_VERIFICATION && !isSsh(t))
	{
		json issuer;
		// The server's certificate lacks an issuer dcd may fetch (see Verify)
		if (!t->verify->needCert.empty())
			issuer = {{"cert", t->verify->needCert}, {"urls", t->verify->needURLs}};
		result = only("certificate", {{"why", certReason(t->verify->error, msg.c_str())}, {"text", clean(msg, MAX_TEXT)}, {"issuer", issuer}});
	}
	else
		result = curlError(res, msg, tunnel);
	endWith(t, result);
}

// resume lets libcurl go on, which calls onWrite at once with what it kept.
static void resume(Transfer *t)
{
	if (!t->easy || !t->paused)
		return;
	t->paused = false;
	const CURLcode res = curl_easy_pause(t->easy, CURLPAUSE_CONT);
	// Without a connection it is over already, and the loop hears of it
	if (res != CURLE_OK && res != CURLE_BAD_FUNCTION_ARGUMENT)
		finish(t, res);
}

// --- what happens by the clock -------------------------------------------------

static uint64_t g_told = 0; // when progress was sent last

// sayProgress tells how far the transfers are, those for which that changed.
static void sayProgress(uint64_t now)
{
	json list = json::array();
	for (const auto &one : g_transfers)
	{
		Transfer *t = one.second;
		if (!t->writer || (t->received == t->toldReceived && t->written == t->toldWritten))
			continue;
		t->toldReceived = t->received;
		t->toldWritten = t->written;
		list.push_back(json::array({t->id, t->received, t->written}));
	}
	if (list.empty())
		return;
	say("progress", list);
	g_told = now / TICK * TICK;
}

// onTime does what is due and returns when the next thing is; UINT64_MAX: never.
static uint64_t onTime(uint64_t now, bool canTell)
{
	uint64_t next = UINT64_MAX;
	const auto due = [&](uint64_t at) {
		if (at > now)
			next = std::min(next, at);
		return at <= now;
	};
	for (const auto &one : g_transfers)
	{
		Transfer *t = one.second;
		// Data does not wait for more of it for long. When it waits anyway, for
		// the rate or for what is written before it, it may
		if (t->fill && t->ready.empty() && t->jobs == 0 && due(tickFrom(t->fill->since + TICK)))
			closeFill(t);
	}
	for (auto &one : g_tasks)
	{
		Task &k = one.second;
		if (k.rate == 0 || k.turns.empty())
			continue;
		giveOut(k);
		if (!k.turns.empty())
			due(tickFrom(now + (uint64_t)std::max(1.0, ((double)nextOf(k) - k.share) / (double)k.rate * 1000)));
	}
	const bool changed = std::any_of(g_transfers.begin(), g_transfers.end(), [](const auto &one) {
		const Transfer *t = one.second;
		return t->writer && (t->received != t->toldReceived || t->written != t->toldWritten);
	});
	if (changed && canTell && due(g_told + PROGRESS))
		sayProgress(now);
	return next;
}

// resumeAll lets the transfers go on for which there is a block again, beginning
// behind the one that got one last.
static void resumeAll()
{
	std::vector<uint64_t> order;
	for (const auto &one : g_transfers)
		if (one.second->paused && one.second->fd >= 0 && !one.second->closing)
			order.push_back(one.first);
	std::rotate(order.begin(), std::upper_bound(order.begin(), order.end(), g_resumed), order.end());
	for (uint64_t id : order)
	{
		const auto t = g_transfers.find(id);
		if (t == g_transfers.end())
			continue;
		if (!blockThere(t->second))
		{
			closeLast(t->second);
			continue;
		}
		g_resumed = id;
		resume(t->second);
	}
}

// --- the first words ---------------------------------------------------------

static bool g_greeted = false;

static void onHello(const json &j, int ca)
{
	uint64_t protocol, buffers;
	if (!j.is_object() || !j.contains("protocol") || !number(j["protocol"], MAX_NUMBER, protocol))
		broken("no protocol was named");
	const bool same = protocol == PROTOCOL;
	bool preferChaCha = false;
	struct stat st;
	if (same && (!has(j, {"protocol", "buffers", "prefer_chacha"}) || !number(j["buffers"], uint64_t(256) << 20, buffers) || buffers < (1 << 20) ||
				 !flag(j["prefer_chacha"], preferChaCha) || fstat(ca, &st) != 0 || !S_ISREG(st.st_mode)))
		broken("the first message is not as it should be");
	curl_version_info_data *v = curl_version_info(CURLVERSION_NOW);
	const auto text = [](const char *s) { return clean(s ? s : "", 64); };
	json protocols = json::array();
	for (const char *const *p = v->protocols; *p; p++)
		protocols.push_back(*p);
	const bool aes = aesGcmInHardware();
	say("hello", {{"protocol", PROTOCOL}, {"version", VERSION}, {"curl", text(v->version)}, {"ssl", text(v->ssl_version)},
				  {"libssh", text(v->libssh_version)}, {"nghttp2", text(v->nghttp2_version)}, {"http2", (v->features & CURL_VERSION_HTTP2) != 0},
				  {"aes_hw", aes}, {"protocols", protocols}});
	if (!same)
	{
		// There is nothing to agree on
		g_writer.flush();
		dlog("dcd speaks protocol %llu, not %llu: ending", (unsigned long long)protocol, (unsigned long long)PROTOCOL);
		quit(1);
	}
	g_greeted = true;
	g_budget = (size_t)buffers;
	g_maxWriters = buffers < (8 << 20) ? 2 : 4;
	g_aesHW = aes && !preferChaCha;
	// By this name, for libcurl keeps one parsed store for all connections only
	// for a file with one. Without any certificate none is trusted
	if (st.st_size > 0)
		g_caFile = "/proc/self/fd/" + std::to_string(ca);
	dlog("dc-dl %s started (%s), %s", VERSION, curl_version(), g_aesHW ? "AES-GCM in hardware" : "ChaCha20 first");
}

static void onMessage(const std::string &message)
{
	const json j = json::parse(message, nullptr, false);
	if (!j.is_object() || j.size() != 1)
		broken("a message that cannot be read");
	const std::string &kind = j.begin().key();
	const json &body = j.begin().value();
	const auto file = [&] {
		const int fd = g_reader.take_descriptor();
		if (fd < 0)
			broken("a message without its file");
		return fd;
	};
	if ((kind == "hello") == g_greeted)
		broken("a message out of turn");
	if (kind == "hello")
		onHello(body, file());
	else if (kind == "start")
		onStart(body);
	else if (kind == "write")
		onFile(body, file());
	else if (kind == "shorten")
		onShorten(body);
	else if (kind == "rate")
		onRate(body);
	else if (kind == "cancel")
		onCancel(body);
	else if (kind == "ping")
		onPing(body);
	else
		broken("a message of an unknown kind");
}

static void readLink()
{
	std::string message;
	for (;;)
		switch (g_reader.next(message))
		{
		case messages::reader::got::message:
			onMessage(message);
			break;
		case messages::reader::got::nothing:
			return;
		case messages::reader::got::closed:
			quit(0); // dcd has no more use for it, or is gone
		case messages::reader::got::broken:
			broken(g_reader.wrong().c_str());
		}
}

// --- main loop -------------------------------------------------------------

int main(int argc, char **argv)
{
	const char *writable = start::protect_relro();
	if (argc == 2 && strcmp(argv[1], "--version") == 0)
	{
		printf("dc-dl %s, %s\n", VERSION, curl_version());
		return 0;
	}
	if (argc > 1 || !start::take_filter(0))
	{
		fprintf(stderr, "dc-dl is started by dcd, with a connection to it\n");
		return 2;
	}
	if (writable)
		dlog("the relocated data stays writable: %s", writable);
	signal(SIGPIPE, SIG_IGN);
	signal(SIGXFSZ, SIG_IGN); // a limit is an error like any other
	g_wake = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
	if (g_wake < 0)
	{
		dlog("eventfd: %s", strerror(errno));
		return 1;
	}
	if (curl_global_init(CURL_GLOBAL_ALL) != CURLE_OK)
		return 1;
	g_exIdx = SSL_CTX_get_ex_new_index(0, nullptr, nullptr, nullptr, exFree);
	if (g_exIdx < 0)
		return 1;
	g_multi = curl_multi_init();
	// dcd splits a download into ranges to get one TCP connection each.
	// With multiplexing (libcurl's default) every range after the first
	// joins the first range's HTTP/2 connection, and one TCP connection is
	// much slower on long or lossy routes. Idle connections are still reused.
	curl_multi_setopt(g_multi, CURLMOPT_PIPELINING, (long)CURLPIPE_NOTHING);

	for (;;)
	{
		const uint64_t next = onTime(nowMs(), !g_writer.waits());
		resumeAll();
		g_writer.flush();
		uint64_t wait = INT_MAX;
		if (std::any_of(g_transfers.begin(), g_transfers.end(), [](const auto &one) { return one.second->easy; }))
			wait = 1000;
		if (next != UINT64_MAX)
		{
			const uint64_t now = nowMs();
			wait = std::min(wait, next > now ? next - now : 0);
		}
		{
			// Without a limit a transfer that waits for a block goes on at once,
			// with one there is time until the batch is written
			std::lock_guard<std::mutex> l(g_doneLock);
			g_hungry = std::any_of(g_transfers.begin(), g_transfers.end(), [](const auto &one) {
				return one.second->paused && one.second->fd >= 0 && one.second->task->rate == 0;
			});
			if (!g_done.empty())
				wait = 0;
		}
		struct curl_waitfd fds[2] = {{0, CURL_WAIT_POLLIN, 0}, {g_wake, CURL_WAIT_POLLIN, 0}};
		if (g_writer.waits())
			fds[0].events |= CURL_WAIT_POLLOUT;
		curl_multi_poll(g_multi, fds, 2, (int)wait, nullptr);

		takeDone();
		if (fds[0].revents & ~CURL_WAIT_POLLOUT)
			readLink();
		int running = 0;
		curl_multi_perform(g_multi, &running);
		CURLMsg *m;
		int left;
		while ((m = curl_multi_info_read(g_multi, &left)))
		{
			if (m->msg != CURLMSG_DONE)
				continue;
			Transfer *t = nullptr;
			curl_easy_getinfo(m->easy_handle, CURLINFO_PRIVATE, (char **)&t);
			finish(t, m->data.result);
		}
	}
}
