"""Exercise the real socket and event loop against a synthetic focused field."""
import errno
import os
import socket
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def main():
    with tempfile.TemporaryDirectory(prefix="voxtype-wire-") as tmp:
        path = Path(tmp, "voxtype-hybrid-fcitx5.sock")
        try:
            with socket.socket(socket.AF_UNIX) as probe:
                probe.bind(str(Path(tmp, "probe.sock")))
        except OSError as exc:
            if exc.errno in (errno.EACCES, errno.EPERM, errno.EAFNOSUPPORT):
                if os.environ.get("REQUIRE_NATIVE_IPC") == "1":
                    raise
                print("SKIP: runner denies local AF_UNIX sockets")
                return 77
            raise
        env = {**os.environ, **dict.fromkeys(
            ("HOME", "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"), tmp)}
        for key in ("WAYLAND_DISPLAY", "DISPLAY", "DBUS_SESSION_BUS_ADDRESS"):
            env.pop(key, None)
        p = subprocess.Popen([sys.argv[1], tmp], env=env, stdin=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 10
            while not path.exists():
                if p.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("synthetic addon didn't bind its socket")
                time.sleep(0.02)
            assert stat.S_IMODE(path.stat().st_mode) == 0o600
            ticket = "1234567887654321"
            def rpc(*fields):
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(2)
                    client.connect(str(path))
                    data = ("\t".join(fields) + "\n").encode()
                    # Deliberately split writes.
                    client.sendall(data[:4])
                    client.sendall(data[4:])
                    return client.makefile("rb").readline().decode().strip()

            assert rpc("BEGIN", ticket, "auto") == "OK"
            assert rpc("PARTIAL", ticket, "e4b8ad") == "OK"
            assert rpc("CHECK", ticket) == "OK"
            assert rpc("COMMIT", ticket, "e4b8ad61") == "OK"
            assert rpc("COMMIT", ticket, "e4b8ad61") == "STALE"
            p.communicate(b"done", timeout=3)
            assert p.returncode == 0
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()


if __name__ == "__main__":
    sys.exit(main())
