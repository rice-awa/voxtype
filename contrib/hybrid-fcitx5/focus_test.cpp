// Real Fcitx core and addon session logic with two synthetic input contexts. No
// display, real apps, microphone, system Fcitx bus or user data is accessed.
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx-utils/event.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <memory>
#include <string>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
#include <vector>
using namespace fcitx;
AddonInstance *voxtypeTestBridge(Instance *);
std::string_view voxtypeTestLine(AddonInstance *, std::string_view);
static void check(bool ok, int l) {
    if (!ok) { std::fprintf(stderr, "focus_test failed: line %d\n", l); std::abort(); }
}
#define CHECK(x) check(bool(x), __LINE__)
#include "test_field.hpp"
int main() {
    char tmp[] = "/tmp/voxtype-fcitx-test-XXXXXX";
    CHECK(mkdtemp(tmp)); std::string root(tmp);
    for (auto key : {"HOME","XDG_CONFIG_HOME","XDG_RUNTIME_DIR","XDG_DATA_HOME","XDG_CACHE_HOME"})
        CHECK(!setenv(key, tmp, 1));
    unsetenv("DISPLAY"); unsetenv("WAYLAND_DISPLAY");
    char cmd[] = "voxtype-test", disabled[] = "--disable=all";
    char *args[] = {cmd, disabled, nullptr};
    {
    Instance inst(2, args);
    inst.initialize();
    std::unique_ptr<AddonInstance> bridge(voxtypeTestBridge(&inst));
    auto field = std::make_unique<Field>(inst.inputContextManager());
    Field other(inst.inputContextManager());
    field->setCapabilityFlags(CapabilityFlag::Preedit);
    field->focusIn();
    auto rpc = [&](const std::string &line) { return voxtypeTestLine(bridge.get(), line); };
    auto id = std::string("0102030405060708");
    field->reportedFrontend = "xim"; CHECK(rpc("BEGIN\t"+id+"\tauto") == "UNSAFE\n");
    field->reportedFrontend = "dbus";
    CHECK(rpc("BEGIN\t"+id+"\tauto") == "OK\n");
    CHECK(rpc("PARTIAL\t"+id+"\te4b8ad61") == "OK\n");
    CHECK(field->inputPanel().clientPreedit().toString() == u8"中a");
    CHECK(field->inputPanel().clientPreedit().toStringForCommit().empty());
    CHECK(field->inputPanel().clientPreedit().cursor() == 4);
    CHECK(rpc("COMMIT\t"+id+"\te4b8ad62") == "OK\n");
    CHECK(field->inputPanel().clientPreedit().empty());
    CHECK(rpc("COMMIT\t"+id+"\te4b8ad62") == "STALE\n");
    CHECK(field->committed == std::vector<std::string>{u8"中b"});
    id.back()='9'; CHECK(rpc("BEGIN\t"+id+"\tfcitx5") == "OK\n");
    CHECK(rpc("PARTIAL\t"+id+"\t61") == "OK\n");
    field->focusOut(); other.focusIn(); other.focusOut(); field->focusIn();
    CHECK(rpc("COMMIT\t"+id+"\t62") == "STALE\n");
    CHECK(field->committed.size() == 1 && other.committed.empty());
    id.back()='a'; field->setCapabilityFlags(CapabilityFlag::Password);
    CHECK(rpc("BEGIN\t"+id+"\toverlay") == "UNSAFE\n");
    field->setCapabilityFlags(CapabilityFlag::Sensitive);
    CHECK(rpc("BEGIN\t"+id+"\tnone") == "UNSAFE\n");
    field->setCapabilityFlags(CapabilityFlag::Preedit);
    field->inputPanel().setClientPreedit(Text("existing IME"));
    CHECK(rpc("BEGIN\t"+id+"\tauto") == "NO_PREEDIT\n");
    CHECK(rpc("PARTIAL\t"+id+"\t62") == "NO_PREEDIT\n");
    CHECK(rpc("COMMIT\t"+id+"\t62") == "UNSAFE\n");
    CHECK(field->inputPanel().clientPreedit().toString() == "existing IME");
    field->inputPanel().setClientPreedit(Text{});
    id.back()='b'; CHECK(rpc("BEGIN\t"+id+"\toverlay") == "NO_PREEDIT\n");
    CHECK(rpc("CANCEL\t"+id) == "OK\n");
    CHECK(rpc("COMMIT\t"+id+"\t62") == "STALE\n");
    id.back()='c'; CHECK(rpc("BEGIN\t"+id+"\tnone") == "NO_PREEDIT\n");
    field->setCapabilityFlags(CapabilityFlag::Password);
    CHECK(rpc("CHECK\t"+id) == "STALE\n");
    field->setCapabilityFlags(CapabilityFlag::Preedit);
    id.back()='e'; CHECK(rpc("BEGIN\t"+id+"\tauto") == "OK\n");
    CHECK(rpc("PARTIAL\t"+id+"\t61") == "OK\n");
    KeyEvent release(field.get(), Key(FcitxKey_Escape), true);
    CHECK(!field->keyEvent(release));
    CHECK(rpc("CHECK\t"+id) == "OK\n");
    CHECK(field->inputPanel().clientPreedit().toString() == "a");
    KeyEvent escape(field.get(), Key(FcitxKey_Escape), false);
    CHECK(!field->keyEvent(escape));
    CHECK(field->inputPanel().clientPreedit().empty());
    CHECK(rpc("CHECK\t"+id) == "STALE\n");
    CHECK(rpc("COMMIT\t"+id+"\t62") == "STALE\n");
    CHECK(field->committed.size() == 1 && other.committed.empty());
    id.back()='d'; CHECK(rpc("BEGIN\t"+id+"\tauto") == "OK\n");
    field.reset(); other.focusIn();
    CHECK(rpc("COMMIT\t"+id+"\t62") == "STALE\n"); CHECK(other.committed.empty());
    }
    std::filesystem::remove_all(root);
}
