// bits.h - a row of bits, one for each piece or file.

#ifndef DCBT_BITS_H
#define DCBT_BITS_H

#include <cstdint>
#include <string>
#include <vector>

#include <libtorrent/bitfield.hpp>

struct Bits
{
	int size = 0;
	std::vector<std::uint8_t> bytes; // the first bit is the highest one

	Bits() = default;
	explicit Bits(int n) : size(n), bytes(size_t(n + 7) / 8, 0) {}

	explicit Bits(libtorrent::bitfield const &b) : Bits(b.size())
	{
		if (size > 0)
			bytes.assign(reinterpret_cast<std::uint8_t const *>(b.data()), reinterpret_cast<std::uint8_t const *>(b.data()) + bytes.size());
		if (size % 8 != 0)
			bytes.back() = std::uint8_t(bytes.back() & (0xff00 >> (size % 8)));
	}

	bool get(int i) const { return i >= 0 && i < size && (bytes[size_t(i) / 8] >> (7 - i % 8) & 1); }
	void set(int i) { bytes[size_t(i) / 8] = std::uint8_t(bytes[size_t(i) / 8] | 0x80 >> (i % 8)); }
	void clear(int i) { bytes[size_t(i) / 8] = std::uint8_t(bytes[size_t(i) / 8] & ~(0x80 >> (i % 8))); }

	int count() const
	{
		int n = 0;
		for (std::uint8_t b : bytes)
			n += __builtin_popcount(b);
		return n;
	}

	bool any() const
	{
		for (std::uint8_t b : bytes)
			if (b != 0)
				return true;
		return false;
	}

	// Without those that are set in the other.
	void take(Bits const &o)
	{
		for (size_t i = 0; i < bytes.size() && i < o.bytes.size(); ++i)
			bytes[i] = std::uint8_t(bytes[i] & ~o.bytes[i]);
	}

	bool operator==(Bits const &o) const { return size == o.size && bytes == o.bytes; }
	bool operator!=(Bits const &o) const { return !(*this == o); }

	// Hexadecimal, one digit for four bits.
	std::string hex() const
	{
		static char const digits[] = "0123456789abcdef";
		std::string out;
		out.reserve(bytes.size() * 2);
		for (std::uint8_t b : bytes)
		{
			out.push_back(digits[b >> 4]);
			out.push_back(digits[b & 15]);
		}
		out.resize(size_t(size + 3) / 4);
		return out;
	}
};

#endif
