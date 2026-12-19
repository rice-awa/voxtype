// Headless, synthetic server for wire_test.py only. Loads no desktop addon;
// takes no real input. Never manually launch this in a desktop runtime.
#include "test_field.hpp"
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/instance.h>
#include <fcitx-utils/event.h>
#include <memory>
#include <string>
#include <unistd.h>
extern "C" fcitx::AddonFactory *fcitx_addon_factory_instance();
int main(int argc, char **argv) {
    const char *runtime = std::getenv("XDG_RUNTIME_DIR");
    if (argc != 2 || !runtime || std::string(runtime) != argv[1] ||
        std::string(runtime).find("/voxtype-wire-") == std::string::npos ||
        std::getenv("WAYLAND_DISPLAY") || std::getenv("DISPLAY")) return 2;
    char name[] = "synthetic-wire", disabled[] = "--disable=all";
    char *params[] = {name, disabled, nullptr};
    fcitx::Instance instance(2, params);
    instance.initialize();
    std::unique_ptr<fcitx::AddonInstance> bridge(
        fcitx_addon_factory_instance()->create(&instance.addonManager()));
    Field field(instance.inputContextManager());
    field.setCapabilityFlags(fcitx::CapabilityFlag::Preedit);
    field.focusIn();
    auto finish = instance.eventLoop().addIOEvent(STDIN_FILENO, fcitx::IOEventFlag::In,
        [&](fcitx::EventSourceIO *, int, fcitx::IOEventFlags) {
            instance.eventLoop().exit(); return false;
        });
    instance.eventLoop().exec();
    return field.committed == std::vector<std::string>{u8"中a"} ? 0 : 1;
}
