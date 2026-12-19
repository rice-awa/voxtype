#include "protocol.hpp"
#include <fcitx-utils/event.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <cerrno>
#include <chrono>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <fcntl.h>
#include <memory>
#include <string>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
#include <unordered_map>
#include <vector>

namespace {
using namespace fcitx;
using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;
struct Fd {
    int n = -1;
    ~Fd() { if (n >= 0) ::close(n); }
    Fd() = default;
    Fd(const Fd &) = delete;
    Fd &operator=(const Fd &) = delete;
};
struct Client {
    Fd fd;
    std::string bytes;
    Clock::time_point start = Clock::now();
    std::unique_ptr<EventSourceIO> watcher;
};
// Everything touching an InputContext runs on Fcitx's event loop. No global
// paste/type API and no fallback to the currently focused context at COMMIT.
class Bridge final : public AddonInstance {
public:
    explicit Bridge(Instance *inst, bool transport = true) : instance(inst) {
        if (transport && !listenLocal()) return;
        for (auto type : {EventType::InputContextFocusOut, EventType::InputContextFocusIn,
                          EventType::InputContextDestroyed, EventType::InputContextReset,
                          EventType::InputContextCapabilityAboutToChange,
                          EventType::InputContextSwitchInputMethod,
                          EventType::InputContextInputMethodDeactivated}) {
            watchers.emplace_back(instance->watchEvent(type, EventWatcherPhase::PreInputMethod,
                [this, type](Event &e) {
                    if (ticket.empty()) return;
                    auto *ctx = static_cast<InputContextEvent &>(e).inputContext();
                    if (type == EventType::InputContextFocusIn || ctx == bound.get()) {
                        abandon(type != EventType::InputContextDestroyed);
                    }
                }));
        }
        // Cancel immediately if the user starts composing or moving within
        // the field. A key release (e.g. release of push-to-talk) isn't a press.
        watchers.emplace_back(instance->watchEvent(EventType::InputContextKeyEvent,
            EventWatcherPhase::PreInputMethod, [this](Event &e) {
                auto &key = static_cast<KeyEvent &>(e);
                if (!key.isRelease() && !ticket.empty() && key.inputContext() == bound.get())
                    abandon(true);
                // Never consume keys, including Escape.
            }));
        if (!transport) return; // Only the synthetic integration harness omits the socket.
        acceptEvent = instance->eventLoop().addIOEvent(listener.n, IOEventFlag::In,
            [this](EventSourceIO *, int, IOEventFlags) { acceptClients(); return true; });
        timer = instance->eventLoop().addTimeEvent(CLOCK_MONOTONIC,
            now(CLOCK_MONOTONIC) + 1000000, 0, [this](EventSourceTime *s, uint64_t) {
                auto n = Clock::now();
                for (auto it = clients.begin(); it != clients.end();) {
                    if (n - it->second->start > 4s) it = clients.erase(it);
                    else ++it;
                }
                if (!ticket.empty() && n - last > 30s) abandon(true);
                s->setNextInterval(1000000);
                s->setOneShot(); return true;
            });
    }
    ~Bridge() override {
        abandon(true);
        // A second Fcitx process must never unlink a live instance's socket.
        if (ownsSocket) ::unlink(socketPath.c_str());
    }

#ifdef VOXTYPE_FCITX_TEST
    std::string_view exercise(std::string_view line) {
        auto r = voxtype::parse(line);
        return r ? dispatch(*r) : "ERROR\n";
    }
#endif

private:
    bool listenLocal() {
        const char *dir = std::getenv("XDG_RUNTIME_DIR");
        struct stat st{};
        if (!dir || dir[0] != '/' || ::lstat(dir, &st) || !S_ISDIR(st.st_mode) ||
            st.st_uid != ::geteuid() || (st.st_mode & 077) != 0) return false;
        socketPath = std::string(dir) + "/voxtype-hybrid-fcitx5.sock";
        sockaddr_un sa{};
        if (socketPath.size() >= sizeof(sa.sun_path)) return false;
        // Keep the lock inode between restarts. Remove only stale, owned sockets.
        auto lockPath = socketPath + ".lock";
        lock.n = ::open(lockPath.c_str(), O_CREAT | O_CLOEXEC | O_RDWR | O_NOFOLLOW, 0600);
        if (lock.n < 0 || ::fstat(lock.n, &st) || !S_ISREG(st.st_mode) ||
            st.st_uid != ::geteuid() || (st.st_mode & 077) ||
            ::flock(lock.n, LOCK_EX | LOCK_NB)) return false;
        if (::lstat(socketPath.c_str(), &st) == 0) {
            if (!S_ISSOCK(st.st_mode) || st.st_uid != ::geteuid() ||
                ::unlink(socketPath.c_str())) return false;
        } else if (errno != ENOENT) return false;
        listener.n = ::socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
        if (listener.n < 0) return false;
        sa.sun_family = AF_UNIX;
        std::memcpy(sa.sun_path, socketPath.c_str(), socketPath.size() + 1);
        if (::bind(listener.n, reinterpret_cast<sockaddr *>(&sa), sizeof(sa))) return false;
        ownsSocket = true;
        return ::chmod(socketPath.c_str(), 0600) == 0 && ::listen(listener.n, 16) == 0;
    }
    void acceptClients() {
        for (int budget = 0; budget < 12; ++budget) {
            int fd = ::accept4(listener.n, nullptr, nullptr, SOCK_NONBLOCK | SOCK_CLOEXEC);
            if (fd < 0) break;
            auto c = std::make_unique<Client>();
            c->fd.n = fd;
            ucred peer{}; socklen_t sz = sizeof(peer);
            if (clients.size() >= 16 || ::getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &peer, &sz) ||
                sz != sizeof(peer) || peer.uid != ::geteuid()) continue;
            c->watcher = instance->eventLoop().addIOEvent(fd, IOEventFlag::In,
                [this](EventSourceIO *, int f, IOEventFlags) { readClient(f); return true; });
            clients.emplace(fd, std::move(c));
        }
    }
    void readClient(int fd) {
        auto it = clients.find(fd);
        if (it == clients.end()) return;
        auto &buf = it->second->bytes;
        char chunk[8192];
        // Bound per-event work; a stalled client must not block input processing.
        for (int i = 0; i < 8; ++i) {
            auto n = ::recv(fd, chunk, sizeof(chunk), 0);
            if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)) return;
            if (n <= 0) break;
            buf.append(chunk, size_t(n));
            auto nl = buf.find('\n', buf.size() - size_t(n));
            if (buf.size() > voxtype::maxLineBytes + 1) break;
            if (nl == buf.npos) {
                if (i == 7) return;
                continue;
            }
            std::string_view reply = "ERROR\n";
            if (nl + 1 == buf.size()) {
                auto request = voxtype::parse(std::string_view(buf).substr(0, nl));
                if (request) reply = dispatch(*request);
            }
            // Single, small response; never retry the mutation if delivery fails.
            (void)::send(fd, reply.data(), reply.size(), MSG_NOSIGNAL | MSG_DONTWAIT);
            break;
        }
        clients.erase(it);
    }
    InputContext *onlyFocus() const {
        InputContext *found = nullptr;
        bool unique = instance->inputContextManager().foreachFocused([&](InputContext *ctx) {
            if (found) return false;
            found = ctx;
            return true;
        });
        return unique && found && found->hasFocus() ? found : nullptr;
    }
    static bool safe(InputContext *c) {
        if (!c) return false;
        // Legacy XIM and unknown frontends cannot be trusted to propagate a
        // password/sensitive content purpose. Never turn their lack of flags
        // into permission to expose or insert a transcript.
        std::string_view frontend = c->frontend();
        if (frontend != "dbus" && frontend != "ibus" && frontend != "wayland" &&
            frontend != "wayland_v2") return false;
        auto caps = c->capabilityFlags();
        return !caps.testAny(CapabilityFlag::PasswordOrSensitive) &&
               !caps.test(CapabilityFlag::Disable);
    }
    bool own(const InputPanel &p) const {
        const auto &txt = p.clientPreedit();
        return !shown.empty() && txt.size() == 1 &&
               txt.formatAt(0).test(TextFormatFlag::DontCommit) && txt.stringAt(0) == shown;
    }
    bool busy(const InputPanel &p) const {
        return (!p.clientPreedit().empty() && !own(p)) || !p.preedit().empty() ||
               (p.candidateList() && p.candidateList()->size()) ||
               !p.auxUp().empty() || !p.auxDown().empty();
    }
    void clearOwned(InputContext *c, bool notify) {
        if (c && own(c->inputPanel())) {
            c->inputPanel().setClientPreedit(Text{});
            shown.clear();
            if (notify && c->hasFocus()) c->updatePreedit();
        } else shown.clear();
    }
    void abandon(bool notify) {
        auto *ctx = bound.get();
        ticket.clear(); bound.unwatch(); native = false;
        // During destruction the weak pointer may still resolve, but method
        // calls on the partially destructed frontend are unsafe.
        if (notify) clearOwned(ctx, true);
        else shown.clear();
    }
    std::string_view dispatch(const voxtype::Request &r) {
        if (!ticket.empty() && Clock::now() - last > 30s) abandon(true);
        if (r.op == "BEGIN") {
            if (!ticket.empty() || std::find(recent.begin(), recent.end(), r.id) != recent.end())
                return "STALE\n";
            auto *ctx = onlyFocus();
            if (!safe(ctx)) return "UNSAFE\n";
            bound = ctx->watch();
            native = (r.arg == "auto" || r.arg == "fcitx5") && !busy(ctx->inputPanel()) &&
                ctx->capabilityFlags().test(CapabilityFlag::Preedit) &&
                !ctx->capabilityFlags().test(CapabilityFlag::ClientUnfocusCommit);
            ticket = r.id; recent.push_back(ticket);
            if (recent.size() > 256) recent.pop_front();
            last = Clock::now();
            return native ? "OK\n" : "NO_PREEDIT\n";
        }
        if (ticket.empty() || r.id != ticket) return "STALE\n";
        if (r.op == "CANCEL") { abandon(true); return "OK\n"; }
        auto *ctx = bound.get();
        if (!safe(ctx) || onlyFocus() != ctx) { abandon(true); return "UNSAFE\n"; }
        last = Clock::now();
        if (busy(ctx->inputPanel())) {
            native = false;
            clearOwned(ctx, true);
            if (r.id != ticket || bound.get() != ctx || onlyFocus() != ctx || !safe(ctx)) {
                abandon(true); return "STALE\n";
            }
            if (r.op == "COMMIT") { abandon(true); return "UNSAFE\n"; }
        }
        if (r.op == "CHECK") return native ? "OK\n" : "NO_PREEDIT\n";
        auto text = voxtype::decode(r.arg);
        if (!text) return "ERROR\n";
        if (r.op == "PARTIAL") {
            if (!native) return "NO_PREEDIT\n";
            if (*text != shown) {
                Text preedit;
                if (!text->empty()) {
                    preedit.append(*text, TextFormatFlags(TextFormatFlag::Underline) | TextFormatFlag::DontCommit);
                    preedit.setCursor(static_cast<int>(text->size())); // UTF-8 byte offset
                }
                shown = *text;
                ctx->inputPanel().setClientPreedit(preedit);
                ctx->updatePreedit();
            }
            return "OK\n";
        }
        // updatePreedit can synchronously fire events, so re-check the ticket
        // and focus after clearing. A lost acknowledgment never causes a replay.
        clearOwned(ctx, true);
        if (r.id != ticket || bound.get() != ctx || onlyFocus() != ctx ||
            !safe(ctx) || busy(ctx->inputPanel())) { abandon(true); return "STALE\n"; }
        abandon(false);
        if (!text->empty()) ctx->commitString(*text);
        return "OK\n";
    }
    Instance *instance;
    Fd lock, listener;
    std::string socketPath, ticket, shown;
    std::deque<std::string> recent;
    TrackableObjectReference<InputContext> bound;
    bool native = false, ownsSocket = false;
    Clock::time_point last{};
    std::vector<std::unique_ptr<HandlerTableEntry<EventHandler>>> watchers;
    std::unique_ptr<EventSourceIO> acceptEvent;
    std::unique_ptr<EventSourceTime> timer;
    std::unordered_map<int, std::unique_ptr<Client>> clients;
};
class Factory final : public AddonFactory {
    AddonInstance *create(AddonManager *manager) override { return new Bridge(manager->instance()); }
};
}
FCITX_ADDON_FACTORY(Factory)

#ifdef VOXTYPE_FCITX_TEST
// These two entry points are never compiled into the installed addon.
fcitx::AddonInstance *voxtypeTestBridge(fcitx::Instance *i) { return new Bridge(i, false); }
std::string_view voxtypeTestLine(fcitx::AddonInstance *b, std::string_view line) {
    return static_cast<Bridge *>(b)->exercise(line);
}
#endif
