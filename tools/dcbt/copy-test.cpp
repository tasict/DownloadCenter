// copy-test.cpp - is memmove of dccommon/copy.h right? Every length up to 200
// bytes and those around its limits, every alignment of both ends, and ranges
// that overlap by any distance up to 70 bytes in both directions. Prints
// nothing and returns 0 when it is; the build stops when not.

#include <cstdint>
#include <cstdio>
#include <vector>

#include "copy.h"

extern "C" void *memmove(void *, const void *, size_t);

static constexpr size_t room = 1 << 17, margin = 128;
static uint8_t before[room], after[room], wanted[room];

// Not made into a call of what is tested here
__attribute__((optimize("no-tree-loop-distribute-patterns", "no-tree-vectorize")))
static void bytes(uint8_t *to, const uint8_t *from, size_t n)
{
	for (size_t i = 0; i < n; ++i)
		to[i] = from[i];
}

__attribute__((optimize("no-tree-loop-distribute-patterns", "no-tree-vectorize")))
static bool same(size_t n)
{
	for (size_t i = 0; i < n; ++i)
		if (after[i] != wanted[i])
			return false;
	return true;
}

// Copies n bytes from one place of the same buffer to another
static bool check(size_t from, size_t to, size_t n)
{
	const size_t used = (from > to ? from : to) + n + margin;
	bytes(after, before, used);
	bytes(wanted, before, used);
	bytes(wanted + to, before + from, n);
	void *const r = memmove(after + to, after + from, n);
	if (r == after + to && same(used))
		return true;
	printf("%zu bytes from %zu to %zu are wrong\n", n, from, to);
	return false;
}

int main()
{
	uint32_t x = 1;
	for (uint8_t &b : before)
		b = uint8_t((x = x * 1664525 + 1013904223) >> 24);
	std::vector<size_t> sizes;
	for (size_t n = 0; n <= 200; ++n)
		sizes.push_back(n);
	for (size_t around : {256, 512, 1024, 1040, 4096, 16384, 32768})
		for (size_t n = around - 18; n <= around + 18; ++n)
			sizes.push_back(n);
	bool good = true;
	for (size_t n : sizes)
	{
		for (size_t a = 0; a < 16; ++a)
			for (size_t b = 0; b < 16; ++b)
			{
				good &= check(margin + a, margin + n + 64 + b, n);
				good &= check(margin + n + 64 + a, margin + b, n);
			}
		for (size_t distance = 0; distance <= 70; ++distance)
			for (size_t a = 0; a < 16; a += n > 200 ? 5 : 1)
			{
				good &= check(margin + a, margin + a + distance, n);
				good &= check(margin + a + distance, margin + a, n);
			}
		// Further than that, but still overlapping
		for (size_t distance = n / 2; n > 200 && distance < n; distance += n / 7 + 3)
		{
			good &= check(margin + 3, margin + 3 + distance, n);
			good &= check(margin + 3 + distance, margin + 3, n);
		}
		if (!good)
			return 1;
	}
	return 0;
}
