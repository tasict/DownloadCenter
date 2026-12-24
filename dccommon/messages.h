// messages.h - the messages between dcd and dc-dl or dc-bt.
//
// They go over the connection each program is born with, descriptor 0, after
// the filter for system calls (start.h). A message is its length in bytes (32
// bits, big-endian) and that many bytes of JSON. A descriptor comes with the
// first byte of the message it belongs to.
//
// Which message brings how many, and what the JSON says, is up to the program.
// Nothing here waits, ends the program or writes to its log; each object is for
// one thread. The other side is dcd/crates/sidecar/src/link.rs.

#ifndef DCCOMMON_MESSAGES_H
#define DCCOMMON_MESSAGES_H

#include <cerrno>
#include <cstdint>
#include <cstring>
#include <deque>
#include <string>

#include <sys/socket.h>
#include <unistd.h>

namespace messages {

constexpr size_t head_size = 4;
// Descriptors in one read. The kernel throws away what does not fit
constexpr size_t room = 16;

class reader
{
public:
	enum class got
	{
		message,
		nothing, // for now: until the descriptor is readable again
		closed,  // by dcd, or dcd is gone
		broken,  // a rule: wrong() says which one. Nothing more can be read
	};

	reader(int fd, size_t most) : fd_(fd), most_(most) {}
	reader(const reader &) = delete;
	reader &operator=(const reader &) = delete;
	~reader()
	{
		for (int d : descriptors_)
			close(d);
	}

	// The next message. What it needs has to be taken before this is called
	// again: a descriptor that is left when no unread byte is belongs to no
	// message, and breaks the rules.
	got next(std::string &message)
	{
		for (;;)
		{
			if (!wrong_.empty())
				return got::broken;
			const size_t unread = bytes_.size() - at_;
			if (unread == 0 && !descriptors_.empty())
				return broke("a descriptor too many");
			if (unread >= head_size)
			{
				const size_t size = length();
				if (size > most_)
					return broke("a message of " + std::to_string(size) + " bytes");
				if (unread - head_size >= size)
				{
					message.assign(bytes_, at_ + head_size, size);
					at_ += head_size + size;
					return got::message;
				}
			}
			const got g = read();
			if (g != got::message)
				return g;
		}
	}

	// The oldest descriptor that nobody took yet, now the caller's; -1 when
	// there is none.
	int take_descriptor()
	{
		if (descriptors_.empty())
			return -1;
		const int d = descriptors_.front();
		descriptors_.pop_front();
		return d;
	}

	const std::string &wrong() const { return wrong_; }

private:
	size_t length() const
	{
		size_t n = 0;
		for (size_t i = 0; i < head_size; ++i)
			n = n << 8 | static_cast<uint8_t>(bytes_[at_ + i]);
		return n;
	}

	got broke(std::string why)
	{
		wrong_ = std::move(why);
		return got::broken;
	}

	// got::message: there is more than before
	got read()
	{
		bytes_.erase(0, at_);
		at_ = 0;
		// A large message does not keep its memory for the small ones after it
		if (bytes_.size() < sizeof buffer_ && bytes_.capacity() > 4 * sizeof buffer_)
			bytes_.shrink_to_fit();
		iovec part = {buffer_, sizeof buffer_};
		alignas(cmsghdr) char control[CMSG_SPACE(room * sizeof(int))];
		msghdr m = {};
		m.msg_iov = &part;
		m.msg_iovlen = 1;
		m.msg_control = control;
		m.msg_controllen = sizeof control;
		ssize_t n;
		do
			n = recvmsg(fd_, &m, MSG_DONTWAIT | MSG_CMSG_CLOEXEC);
		while (n < 0 && errno == EINTR);
		if (n < 0)
		{
			if (errno == EAGAIN || errno == EWOULDBLOCK)
				return got::nothing;
			// It went away without reading what was sent to it
			if (errno == ECONNRESET)
				return got::closed;
			return broke(strerror(errno));
		}
		for (cmsghdr *c = CMSG_FIRSTHDR(&m); c; c = CMSG_NXTHDR(&m, c))
			if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS)
				for (size_t i = 0; i < (c->cmsg_len - CMSG_LEN(0)) / sizeof(int); ++i)
				{
					int d;
					memcpy(&d, CMSG_DATA(c) + i * sizeof d, sizeof d);
					descriptors_.push_back(d);
				}
		if (m.msg_flags & MSG_CTRUNC)
			return broke("a descriptor was lost");
		if (n == 0)
			return got::closed;
		bytes_.append(buffer_, static_cast<size_t>(n));
		return got::message;
	}

	const int fd_;
	const size_t most_;
	std::string bytes_, wrong_; // read; a message begins at at_
	size_t at_ = 0;
	std::deque<int> descriptors_;
	char buffer_[64 * 1024];
};

class writer
{
public:
	writer(int fd, size_t most) : fd_(fd), most_(most) {}
	writer(const writer &) = delete;
	writer &operator=(const writer &) = delete;

	// Sends a message, or keeps what dcd does not take yet. False when it is too
	// large: nothing of it is sent.
	bool put(const std::string &message)
	{
		if (message.size() > most_ || message.size() > UINT32_MAX)
			return false;
		for (size_t i = head_size; i-- > 0;)
			bytes_.push_back(static_cast<char>(message.size() >> (8 * i) & 0xff));
		bytes_ += message;
		flush();
		return true;
	}

	// Sends what waits, as far as dcd takes it: when the descriptor is writable.
	// Once dcd is gone nothing waits any more; the reader says that it is.
	void flush()
	{
		while (at_ < bytes_.size())
		{
			const ssize_t n = send(fd_, bytes_.data() + at_, bytes_.size() - at_, MSG_DONTWAIT | MSG_NOSIGNAL);
			if (n >= 0)
				at_ += static_cast<size_t>(n);
			else if (errno == EAGAIN || errno == EWOULDBLOCK)
				break;
			else if (errno != EINTR)
				at_ = bytes_.size();
		}
		if (at_ == bytes_.size())
		{
			// One that was large does not keep its memory
			if (bytes_.capacity() > 256 * 1024)
				std::string().swap(bytes_);
			bytes_.clear();
			at_ = 0;
		}
		else if (at_ > 256 * 1024)
		{
			bytes_.erase(0, at_);
			at_ = 0;
		}
	}

	// Whether something is not sent yet.
	bool waits() const { return at_ < bytes_.size(); }

private:
	const int fd_;
	const size_t most_;
	std::string bytes_; // sent up to at_
	size_t at_ = 0;
};

} // namespace messages

#endif
