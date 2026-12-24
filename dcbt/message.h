// message.h - what is in the messages from dcd.
//
// Every field is there, in the type named, and no other: nothing has a default.

#ifndef DCBT_MESSAGE_H
#define DCBT_MESSAGE_H

#include <cstdint>
#include <initializer_list>
#include <string>
#include <vector>

#include "json.hpp"

using json = nlohmann::json;

// The name of a field that is missing, not known, of another type, or has a
// value that is not allowed.
struct Wrong
{
	std::string field;
};

// The largest number that every reader of JSON gets right.
constexpr std::int64_t max_number = (std::int64_t(1) << 53) - 1;

class Fields
{
public:
	Fields(json const &object, std::initializer_list<char const *> names) : object_(object)
	{
		if (!object.is_object())
			throw Wrong{""};
		for (char const *name : names)
			if (!object.contains(name))
				throw Wrong{name};
		if (object.size() == names.size())
			return;
		for (auto it = object.begin(); it != object.end(); ++it)
		{
			bool known = false;
			for (char const *name : names)
				known = known || it.key() == name;
			if (!known)
				throw Wrong{it.key().substr(0, 64)};
		}
	}

	json const &any(char const *name) const { return object_[name]; }

	std::int64_t number(char const *name, std::int64_t from, std::int64_t to) const
	{
		json const &v = object_[name];
		if (!v.is_number_unsigned() || v.get<std::uint64_t>() > std::uint64_t(to))
			throw Wrong{name};
		std::int64_t n = v.get<std::int64_t>();
		if (n < from)
			throw Wrong{name};
		return n;
	}

	bool flag(char const *name) const
	{
		json const &v = object_[name];
		if (!v.is_boolean())
			throw Wrong{name};
		return v.get<bool>();
	}

	// NUL would end it early somewhere.
	std::string const &text(char const *name, size_t most) const
	{
		json const &v = object_[name];
		if (!v.is_string())
			throw Wrong{name};
		std::string const &s = v.get_ref<std::string const &>();
		if (s.size() > most || s.find('\0') != std::string::npos)
			throw Wrong{name};
		return s;
	}

	std::vector<std::string> texts(char const *name, size_t most = SIZE_MAX) const
	{
		json const &v = object_[name];
		if (!v.is_array() || v.size() > most)
			throw Wrong{name};
		std::vector<std::string> out;
		for (json const &x : v)
		{
			if (!x.is_string() || x.get_ref<std::string const &>().find('\0') != std::string::npos)
				throw Wrong{name};
			out.push_back(x.get<std::string>());
		}
		return out;
	}

private:
	json const &object_;
};

// short_text is a text for dcd of at most so many bytes: valid UTF-8, with
// U+FFFD in place of what is not.
static std::string short_text(std::string const &s, size_t most)
{
	std::string out;
	for (size_t i = 0; i < s.size();)
	{
		unsigned char const c = static_cast<unsigned char>(s[i]);
		size_t n = c < 0x80 ? 1 : c >= 0xc2 && c < 0xe0 ? 2 : c >= 0xe0 && c < 0xf0 ? 3 : c >= 0xf0 && c < 0xf5 ? 4 : 0;
		bool good = n > 0 && i + n <= s.size();
		for (size_t k = 1; good && k < n; ++k)
			good = (static_cast<unsigned char>(s[i + k]) & 0xc0) == 0x80;
		if (good && n > 1)
		{
			unsigned char const d = static_cast<unsigned char>(s[i + 1]);
			good = !(c == 0xe0 && d < 0xa0) && !(c == 0xed && d > 0x9f) && !(c == 0xf0 && d < 0x90) && !(c == 0xf4 && d > 0x8f);
		}
		std::string const next = good ? s.substr(i, n) : std::string("\xef\xbf\xbd");
		if (out.size() + next.size() > most)
			break;
		out += next;
		i += good ? n : 1;
	}
	return out;
}

#endif
