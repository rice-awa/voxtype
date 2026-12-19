#pragma once

#include <algorithm>
#include <optional>
#include <string>
#include <string_view>
#include <fcitx-utils/utf8.h>

namespace voxtype {
constexpr size_t maxTextBytes = 256 * 1024;
constexpr size_t maxLineBytes = maxTextBytes * 2 + 80;
struct Request {
    std::string_view op;
    std::string_view id;
    std::string_view arg;
};
inline int nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}
inline std::optional<Request> parse(std::string_view line) {
    if (line.size() > maxLineBytes) return {};
    const auto tab = line.find('\t');
    if (tab == line.npos) return {};
    auto op = line.substr(0, tab);
    auto tail = line.substr(tab + 1);
    auto next = tail.find('\t');
    auto id = tail.substr(0, next);
    if (id.size() < 16 || id.size() > 64 ||
        !std::all_of(id.begin(), id.end(), [](char c) { return nibble(c) >= 0; }))
        return {};
    if (op == "CANCEL" || op == "CHECK") {
        if (next != tail.npos) return {};
        return Request{op, id, {}};
    }
    if (next == tail.npos) return {};
    auto arg = tail.substr(next + 1);
    if (op == "BEGIN") {
        if (!(arg == "auto" || arg == "fcitx5" || arg == "overlay" || arg == "none")) return {};
    } else if (op != "PARTIAL" && op != "COMMIT") return {};
    return Request{op, id, arg};
}
inline std::optional<std::string> decode(std::string_view hex) {
    if (hex.size() % 2 || hex.size() / 2 > maxTextBytes) return {};
    std::string result;
    result.reserve(hex.size() / 2);
    for (size_t i = 0; i < hex.size(); i += 2) {
        int a = nibble(hex[i]), b = nibble(hex[i + 1]);
        if (a < 0 || b < 0 || (a == 0 && b == 0)) return {};
        result.push_back(static_cast<char>((a << 4) | b));
    }
    if (!result.empty() && !fcitx::utf8::validate(result)) return {};
    return result;
}
}
