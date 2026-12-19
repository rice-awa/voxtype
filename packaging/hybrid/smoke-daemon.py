#!/usr/bin/env python3
"""Run only with a temporary HOME and the four public ONNX model files; never record audio."""
import json
from pathlib import Path
import resource
import signal
import subprocess
import sys
import tempfile
import time

resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
assert not Path("/dev/snd").exists(), "refusing to smoke-test with a real audio device mounted"
if len(sys.argv) != 3:
    sys.exit("usage: smoke-daemon.py /installed/voxtype-hybrid /verified/public/model")
binary = str(Path(sys.argv[1]).resolve())
model = Path(sys.argv[2]).resolve(strict=True)
assert model.is_dir()
assert Path(binary).name == "voxtype-hybrid"
with tempfile.TemporaryDirectory(prefix="local-hybrid-no-audio-") as t:
    base = Path(t)
    run, home = base / "run", base / "home"
    for d in (run, home):
        d.mkdir(mode=0o700)
    env = dict(PATH="/usr/bin:/bin", LANG="C.UTF-8", HOME=str(home),
               XDG_CONFIG_HOME=str(home / "config"), XDG_RUNTIME_DIR=str(run),
               XDG_DATA_HOME=str(home / "data"), XDG_CACHE_HOME=str(home / "cache"),
               DBUS_SESSION_BUS_ADDRESS=f"unix:path={base}/no-dbus",
               HTTPS_PROXY="http://127.0.0.1:1", ALL_PROXY="http://127.0.0.1:1")
    assert "DEEPSEEK_API_KEY" not in env and not (run / "voxtype-hybrid-fcitx5.sock").exists()
    cfg = base / "hybrid.toml"
    state = base / "observed-state"
    cfg.write_text(f'state_file = {json.dumps(str(state), ensure_ascii=False)}\n[hybrid]\nenabled = true\nmodel_dir = {json.dumps(str(model), ensure_ascii=False)}\nthreads = 4\n[hybrid.cloud]\nenabled = false\n[hotkey]\nenabled = false\n[audio]\ndevice = "not-a-real-microphone"\nkeep_failed_recordings = false\n[history]\nenabled = false\n')
    ready = run / "voxtype" / "hybrid-ready"
    log = base / "synthetic.log"
    with log.open("w") as out:
        p = subprocess.Popen([binary, "--config", str(cfg), "--tray=false", "--omarchy-link-settings-plugin=false", "daemon"],
                             env=env, stdout=out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    try:
        until = time.monotonic() + 105
        while not ready.exists() and p.poll() is None and time.monotonic() < until:
            time.sleep(.05)
        if not ready.exists():
            # Only this synthetic session with no user text, secrets or real audio.
            print(log.read_text(errors="replace")[-3500:])
            raise RuntimeError(f"model startup did not publish readiness (exit={p.poll()})")
        assert ready.read_text().startswith(str(p.pid) + ":")
        # Verify this is the shipped isolated model process, not a model-less stub.
        helper = Path(binary).with_name("voxtype-hybrid-zipformer").resolve()
        children = set()
        for task in Path(f"/proc/{p.pid}/task").iterdir():
            try:
                children.update((task / "children").read_text().split())
            except FileNotFoundError:
                pass
        def right_exe(pid):
            try:
                return Path(f"/proc/{pid}/exe").samefile(helper)
            except OSError:
                return False
        # Some container kernels omit /task/TID/children even for live children.
        # Only use a direct kernel-reported parent and an exact executable inode.
        if not any(right_exe(pid) for pid in children):
            for item in Path("/proc").iterdir():
                if not item.name.isdecimal():
                    continue
                try:
                    parent = next(line for line in (item / "status").read_text().splitlines()
                                  if line.startswith("PPid:")).split()[1]
                except (OSError, StopIteration, IndexError):
                    continue
                if parent == str(p.pid) and right_exe(item.name):
                    children.add(item.name)
                    break
        assert any(right_exe(pid) for pid in children), (
            "shipped model worker not found among daemon children at readiness")
        print("PASS: production daemon initialized the actual pinned model and published PID/start-time readiness.", flush=True)
        c = subprocess.run([binary, "--config", str(cfg), "record", "start"], env=env,
                           stdin=subprocess.DEVNULL, capture_output=True, timeout=8)
        if c.returncode:
            raise RuntimeError(f"Synthetic record command failed: {c.stderr[-350:]!r}")
        until = time.monotonic() + 6
        while "hybrid recording not started" not in log.read_text(errors="replace") and p.poll() is None and time.monotonic() < until:
            time.sleep(.05)
        msgs = log.read_text(errors="replace")
        if "Fcitx5 focus guard unavailable" not in msgs or p.poll() is not None:
            raise RuntimeError("Expected fail-closed focus guard; got synthetic log: " + msgs[-1500:])
        assert state.read_text().strip() == "idle" and not (run/"voxtype-hybrid-fcitx5.sock").exists()
        print("PASS: no-Fcitx start denied before audio; state stays idle; cloud off.", flush=True)
        p.send_signal(signal.SIGTERM)
        assert p.wait(timeout=15)==0 and not ready.exists(), "daemon readiness not cleared on shutdown"
        print("PASS: SIGTERM removed session readiness.")
    finally:
        if p.poll() is None:
            p.terminate()
            try: p.wait(timeout=8)
            except subprocess.TimeoutExpired: p.kill(); p.wait()
