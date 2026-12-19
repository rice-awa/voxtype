#!/usr/bin/env python3
"""Optional integration test on a private headless compositor; only synthetic input."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time


def main(binary):
    with tempfile.TemporaryDirectory(prefix="voxtype-preview-") as tmp:
        root = Path(tmp)
        config = root / "sway.conf"
        config.write_text("output HEADLESS-1 mode 1280x720\nxwayland disable\n")
        env = dict(os.environ, HOME=tmp, XDG_RUNTIME_DIR=tmp,
                   XDG_CONFIG_HOME=tmp, XDG_CACHE_HOME=tmp, XDG_DATA_HOME=tmp,
                   DBUS_SESSION_BUS_ADDRESS=f"unix:path={tmp}/absent",
                   WLR_BACKENDS="headless", WLR_RENDERER="pixman",
                   WLR_LIBINPUT_NO_DEVICES="1", NO_AT_BRIDGE="1", GSETTINGS_BACKEND="memory")
        for k in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "SWAYSOCK", "I3SOCK"):
            env.pop(k, None)
        with subprocess.Popen(["sway", "-c", str(config)], env=env,
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.PIPE) as compositor:
            try:
                for _ in range(150):
                    sockets = [p for p in root.glob("wayland-*") if p.is_socket()]
                    if sockets:
                        break
                    if compositor.poll() is not None:
                        raise RuntimeError(compositor.stderr.read().decode(errors="replace"))
                    time.sleep(.04)
                else:
                    raise TimeoutError("headless compositor did not come up")
                env.update(WAYLAND_DISPLAY=sockets[0].name, WAYLAND_DEBUG="1")
                log = root / "client.log"
                with log.open("wb") as trace, subprocess.Popen([binary], env=env,
                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=trace) as client:
                    try:
                        partial = "你好 World <markup is literal>".encode().hex().encode()
                        for msg in [b"L\t30", b"P\t" + partial, b"L\t0", b"L\t99",
                                    b"W", b"F\t" + partial, b"S\t" + partial, b"C"]:
                            client.stdin.write(msg + b"\n")
                            client.stdin.flush()
                            time.sleep(.16)
                        assert client.wait(timeout=4) == 0 and not client.stdout.read()
                    finally:
                        if client.poll() is None:
                            client.kill()
                events = log.read_text(errors="replace")
                assert "get_layer_surface" in events and "voxtype-hybrid-preview" in events
                assert re.search(r"set_anchor\(2\)", events), "not anchored bottom"
                assert not re.search(r"set_keyboard_interactivity\([1-9]", events), "focusable layer"
                # libwayland debug formats may use @ or # for object ids.
                # Inspect each input region at the moment it is applied (ids may be reused).
                regions = {}
                applied = []
                for line in events.splitlines():
                    new = re.search(r"create_region\(new id wl_region[@#](\d+)", line)
                    add = re.search(r"wl_region[@#](\d+)\.add\(", line)
                    apply = re.search(r"set_input_region\(wl_region[@#](\d+)", line)
                    if new: regions[new[1]] = True
                    if add: regions[add[1]] = False
                    if apply: applied.append(regions.get(apply[1], False))
                assert applied and all(applied), "missing or non-empty input region"
                assert "xdg_wm_base" not in "\n".join(x for x in events.splitlines()
                        if "get_xdg_surface" in x), "ordinary window created"
                assert "Gtk-WARNING" not in events and "Gtk-CRITICAL" not in events
                print("PASS: mapped bottom layer; never requested keyboard focus; input region installed; clear exited")
            finally:
                compositor.terminate()
                try:
                    compositor.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    compositor.kill()


if __name__ == "__main__":
    main(sys.argv[1])
