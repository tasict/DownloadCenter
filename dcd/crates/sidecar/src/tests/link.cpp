// link.cpp - the other side of the link, to try dccommon/messages.h.
//
// Descriptor 0 is the link. What a message begins with says what becomes of it:
//
//   <digit>...        takes so many descriptors and answers with the length of
//                     the message, a sum of its bytes, and what can be read from
//                     each descriptor
//   many <n> <size>   sends n messages of that size, and answers `sent` before
//                     anybody has read them when it still hears what it is told
//   large <size>      tries to send one message of that size and says whether
//                     it was refused
//
// Prints why it ended.
//
//   g++ -std=c++17 -static -I dccommon -o link dcd/crates/sidecar/src/tests/link.cpp

#include "messages.h"
#include "start.h" // both are in the same program

#include <cstdio>
#include <cstdlib>

#include <poll.h>

static const size_t most = 1024 * 1024;

static std::string contents(int fd)
{
	char part[256];
	const ssize_t n = pread(fd, part, sizeof part, 0);
	close(fd);
	return n < 0 ? strerror(errno) : std::string(part, static_cast<size_t>(n));
}

static std::string answer(messages::reader &in, const std::string &message)
{
	unsigned long sum = 0;
	for (char c : message)
		sum = sum * 31 + static_cast<unsigned char>(c);
	std::string out = std::to_string(message.size()) + " " + std::to_string(sum & 0xffffffff);
	for (int i = 0; i < message[0] - '0'; ++i)
	{
		const int fd = in.take_descriptor();
		out += fd < 0 ? " none" : " [" + contents(fd) + "]";
	}
	return out;
}

int main()
{
	messages::reader in(0, most);
	messages::writer out(0, most);
	for (;;)
	{
		pollfd p = {0, static_cast<short>(POLLIN | (out.waits() ? POLLOUT : 0)), 0};
		if (poll(&p, 1, -1) < 0)
			return 2;
		if (p.revents & POLLOUT)
			out.flush();
		std::string message;
		for (;;)
		{
			const messages::reader::got got = in.next(message);
			if (got == messages::reader::got::nothing)
				break;
			if (got == messages::reader::got::closed)
			{
				puts("closed");
				return 0;
			}
			if (got == messages::reader::got::broken)
			{
				printf("broken: %s\n", in.wrong().c_str());
				return 1;
			}
			int count = 0, size = 0;
			if (sscanf(message.c_str(), "many %d %d", &count, &size) == 2)
			{
				for (int i = 0; i < count; ++i)
					out.put(std::string(static_cast<size_t>(size), static_cast<char>('a' + i % 26)));
				fprintf(stderr, "%s\n", out.waits() ? "waits" : "all is gone");
			}
			else if (sscanf(message.c_str(), "large %d", &size) == 1)
			{
				const bool sent = out.put(std::string(static_cast<size_t>(size), 'x'));
				out.put(sent ? "sent" : "refused");
			}
			else
				out.put(answer(in, message));
		}
	}
}
