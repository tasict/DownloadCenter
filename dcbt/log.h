// log.h - the log of dc-bt: lines of text on descriptor 2, which dcd keeps.

#ifndef DCBT_LOG_H
#define DCBT_LOG_H

#include <algorithm>
#include <cstdarg>
#include <cstdio>
#include <ctime>
#include <string>

// char_at is the length of the character at s[i], 0 when it is none that may
// be shown: a control character, one that changes the line or the direction
// of the text, or bytes that are not UTF-8.
static size_t char_at(std::string const &s, size_t i)
{
	auto at = [&](size_t k) { return k < s.size() ? (unsigned char)s[k] : 0u; };
	unsigned c = at(i);
	if (c < 0x80)
		return c >= 0x20 && c != 0x7f ? 1 : 0;
	size_t n = c >= 0xc2 && c < 0xe0 ? 2 : c >= 0xe0 && c < 0xf0 ? 3 : c >= 0xf0 && c < 0xf5 ? 4 : 0;
	unsigned v = n == 2 ? c & 0x1f : n == 3 ? c & 0x0f : c & 0x07;
	for (size_t k = 1; k < n; ++k)
	{
		if ((at(i + k) & 0xc0) != 0x80)
			return 0;
		v = v << 6 | (at(i + k) & 0x3f);
	}
	if (v < 0xa0 || (n == 3 && v < 0x800) || (n == 4 && (v < 0x10000 || v > 0x10ffff)) || (v >= 0xd800 && v < 0xe000) ||
		(v >= 0x2028 && v <= 0x202e) || (v >= 0x2066 && v <= 0x2069))
		return 0;
	return n;
}

// printable writes what cannot be shown as \xNN; quote: also what would end
// a quoted text.
static std::string printable(std::string const &s, bool quote)
{
	std::string out;
	out.reserve(s.size() + 2);
	for (size_t i = 0; i < s.size();)
	{
		size_t n = char_at(s, i);
		if (quote && (s[i] == '"' || s[i] == '\\'))
			out += '\\';
		if (n > 0)
			out.append(s, i, n);
		else
		{
			char hex[8];
			snprintf(hex, sizeof hex, "\\x%02x", (unsigned)(unsigned char)s[i]);
			out += hex;
			n = 1;
		}
		i += n;
	}
	return out;
}

// in_quotes is how the log shows what somebody else chose (names, paths,
// addresses, messages): it cannot pass for the rest of the line.
static std::string in_quotes(std::string const &s)
{
	static const size_t most = 1000;
	return "\"" + printable(s.substr(0, most), true) + (s.size() > most ? "\"..." : "\"");
}

static void dlog(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static void dlog(const char *fmt, ...)
{
	va_list ap, again;
	va_start(ap, fmt);
	va_copy(again, ap);
	int n = vsnprintf(nullptr, 0, fmt, ap);
	va_end(ap);
	std::string text(size_t(std::max(n, 0)) + 1, '\0');
	vsnprintf(&text[0], text.size(), fmt, again);
	va_end(again);
	text.pop_back();
	char ts[32];
	time_t now = time(nullptr);
	struct tm tm;
	localtime_r(&now, &tm);
	strftime(ts, sizeof ts, "%Y/%m/%d %H:%M:%S", &tm);
	// In one piece, for other threads log too, and always a single line
	std::string line = std::string(ts) + " dc-bt: " + printable(text, false) + "\n";
	fwrite(line.data(), 1, line.size(), stderr);
	fflush(stderr);
}

#endif
