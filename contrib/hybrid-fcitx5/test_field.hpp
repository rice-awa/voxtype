#pragma once
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <cstdlib>
#include <vector>
#include <string>

struct Field : fcitx::InputContext {
    std::vector<std::string> committed;
    explicit Field(fcitx::InputContextManager &m) : InputContext(m, "synthetic") { created(); }
    ~Field() override { destroy(); }
    const char *frontend() const override { return reportedFrontend; }
    const char *reportedFrontend = "dbus";
    void commitStringImpl(const std::string &v) override { committed.push_back(v); }
    void deleteSurroundingTextImpl(int, unsigned int) override { std::abort(); }
    void forwardKeyImpl(const fcitx::ForwardKeyEvent &) override { std::abort(); }
    void updatePreeditImpl() override {}
};
