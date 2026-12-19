#include "protocol.hpp"
#include <cstdlib>
using namespace voxtype;
static void expect(bool cond) { if (!cond) std::abort(); }
int main() {
    std::string id = "abcdeffedcba0123";
    for (auto mode : {"auto", "fcitx5", "overlay", "none"})
        expect(bool(parse("BEGIN\t" + id + "\t" + mode)));
    expect(!parse("BEGIN\t" + id + "\tbad"));
    expect(!parse("CHECK\tshort"));
    expect(!parse("CHECK\t" + id + "\tnot-allowed"));
    expect(!parse("CHECK\t123456789012345g"));
    expect(bool(parse("CANCEL\t" + id)));
    expect(!parse("COMMIT\t" + id));
    expect(decode("e4b8ade69687f09f99") == std::nullopt);
    expect(decode("e4b8ad6120f09f9982") == u8"中a 🙂");
    expect(!decode("610062") && !decode("ff") && !decode("0") && !decode("gg"));
    expect(decode("") == "");
    expect(!decode(std::string(maxTextBytes * 2 + 2, '1')));
}
