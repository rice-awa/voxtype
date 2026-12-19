#!/usr/bin/env python3
"""Materialize the exact inactive OpenVINO Rust source without its native SDK submodules.

Only for this fork's isolated Hybrid CI. No manifest edits, no crates.io replacement,
and no lockfile update. An OpenVINO-enabled build must NOT use this configuration.
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib


def main():
    lock = tomllib.loads(Path("Cargo.lock").read_text())
    sources = {p["source"] for p in lock["package"]
               if p["name"] == "openvino-genai" and "source" in p}
    url = "https://github.com/voxtype/openvino-rs"
    branch = "whisper-pipeline-with-properties"
    prefix = f"git+{url}?branch={branch}#"
    assert len(sources) == 1
    source, = sources
    sha = source.removeprefix(prefix)
    if not source.startswith(prefix) or not re.fullmatch(r"[0-9a-f]{40}", sha):
        raise ValueError("unexpected optional source; check updated upstream patch")

    # Require a new directory, not a user's existing CARGO_HOME.
    root = Path(sys.argv[1]).resolve()
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    checkout = root / "openvino"
    run = subprocess.run
    run(["git", "init", "-q", str(checkout)], check=True)
    git = ["git", "-C", str(checkout)]
    run(git + ["fetch", "-q", "--depth=1", "--no-recurse-submodules", url, sha], check=True)
    run(git + ["checkout", "-q", "--no-recurse-submodules", "--detach", "FETCH_HEAD"], check=True)
    assert subprocess.check_output(git + ["rev-parse", "HEAD"], text=True).strip() == sha

    for manifest in sorted((checkout / "crates").glob("*/Cargo.toml")):
        crate = manifest.parent
        # Git verified every checkout blob; checksum each vendored file as Cargo expects.
        files = {str(f.relative_to(crate)): hashlib.sha256(f.read_bytes()).hexdigest()
                 for f in sorted(crate.rglob("*")) if f.is_file()}
        (crate / ".cargo-checksum.json").write_text(json.dumps({"files": files, "package": None}))
    (root / "config.toml").write_text(
        f'[source.openvino-original]\ngit = "{url}"\nbranch = "{branch}"\n'
        'replace-with = "openvino-optional-directory"\n\n'
        '[source.openvino-optional-directory]\n'
        f'directory = {json.dumps(str(checkout / "crates"))}\n')
    print(f"Verified inactive OpenVINO source {sha}; its SDK is not a Hybrid build input.")


if __name__ == "__main__":
    main()
