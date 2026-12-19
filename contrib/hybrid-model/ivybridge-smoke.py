#!/usr/bin/env python3
"""Check the actual package on a restricted Ivy Bridge CPU, without a mic or cloud key.

Args: QEMU SYSROOT INSTALLED_VOXTYPE_HYBRID MODEL_DIR PUBLIC_0_WAV.
Requires an amd64 build host, cc, qemu-x86_64 and the model author's pinned 0.wav.
Emulation tests instruction dispatch, not real laptop latency/desktop support.
"""
import hashlib
import os
from pathlib import Path
import resource
import select
import signal
import struct
import subprocess
import sys
import tempfile
import time
import wave

WAV_SHA256 = "7d93384ca14702cc584a7a33fe2fed92e89e708549161cb12ea38c916882103b"
ENV = {"PATH": "/usr/bin:/bin", "LANG": "C"}
if len(sys.argv) != 6:
    sys.exit(__doc__)
qemu, root, daemon, model, wav = (Path(x).resolve(strict=True) for x in sys.argv[1:])
worker = daemon.with_name("voxtype-hybrid-zipformer")
assert daemon.name == "voxtype-hybrid" and worker.is_file()
assert wav.stat().st_size < 1_000_000 and hashlib.sha256(wav.read_bytes()).hexdigest() == WAV_SHA256
resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
guest = [str(qemu), "-cpu", "IvyBridge-v1", "-L", str(root)]

with tempfile.TemporaryDirectory() as t:
    probe = Path(t) / "cpuid"
    subprocess.run(["cc", "-O2", "-march=x86-64", str(Path(__file__).with_name("ivybridge-cpuid.c")),
                    "-o", str(probe)], env=ENV, check=True, timeout=60)
    subprocess.run(guest + [str(probe)], env=ENV, check=True, timeout=30)
    subprocess.run(guest + [str(probe), "avx"], env=ENV, check=True, timeout=30)
    # Negative controls: the emulator must really reject three newer instructions.
    for op in ("avx2", "bmi2", "fma"):
        result = subprocess.run(guest + [str(probe), op], env=ENV, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, timeout=30)
        assert result.returncode in (-signal.SIGILL, 128 + signal.SIGILL), (op, result.returncode)
    print("PASS: AVX arithmetic ran; AVX2, BMI2 and FMA3 controls each raised SIGILL.", flush=True)

subprocess.run(guest + [str(daemon), "--version"], env=ENV, check=True, timeout=45)
p = subprocess.Popen(guest + [str(worker), str(model), "2"], env=ENV,
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)


def exact(n, end):
    data = bytearray()
    while len(data) < n:
        wait = end - time.monotonic()
        if wait <= 0 or not select.select([p.stdout], [], [], wait)[0]:
            raise TimeoutError("model worker did not answer")
        block = os.read(p.stdout.fileno(), n - len(data))
        if not block:
            raise RuntimeError(f"worker exited during inference: {p.poll()}")
        data.extend(block)
    return bytes(data)


def read(secs=120):
    end = time.monotonic() + secs
    tag, size = struct.unpack("<cI", exact(5, end))
    assert size <= 256 * 1024
    return tag, exact(size, end)


def send(tag, data=b""):
    out = memoryview(struct.pack("<cI", tag, len(data)) + data)
    while out:
        out = out[os.write(p.stdin.fileno(), out):]


try:
    assert read(240) == (b"R", b"")
    send(b"N")
    assert read() == (b"R", b"")
    updates, first, total = 0, None, 0
    with wave.open(str(wav)) as source:
        assert (source.getframerate(), source.getnchannels(), source.getsampwidth()) == (16000, 1, 2)
        while raw := source.readframes(1280):
            pcm = struct.unpack(f"<{len(raw) // 2}h", raw)
            send(b"A", struct.pack(f"<{len(pcm)}f", *(s / 32768.0 for s in pcm)))
            total += len(pcm)
            tag, data = read()
            assert tag in (b"R", b"P")
            if tag == b"P" and data.decode("utf8"):
                first = total if first is None else first
                updates += 1
    send(b"F")
    tag, data = read()
    text = data.decode("utf8")
    assert tag == b"F" and updates > 0 and any("\u3400" <= c <= "\u9fff" for c in text)
    print(f"PASS: {updates} changing partials, first at {first / 16:.0f} ms of public input; "
          f"{len(text)} final characters under Ivy Bridge.", flush=True)
    send(b"N")
    assert read() == (b"R", b"")
    send(b"X")
    assert read() == (b"R", b"")
    send(b"Q")
    p.stdin.close()
    assert p.wait(timeout=30) == 0
finally:
    if p.poll() is None:
        p.kill()
        p.wait()
