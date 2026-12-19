#!/bin/bash
# Build two side-by-side, non-autostarting packages in native Ubuntu amd64.
# Requires Rust, dpkg-dev, CMake and the dependencies documented in the workflow.
set -euo pipefail
repo=$(cd -- "$(dirname -- "$0")/../.." && pwd)
out=$(realpath -m "${1:-$repo/dist/hybrid}")
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
source /etc/os-release
[[ $(dpkg --print-architecture) == amd64 ]] || { echo 'Standard amd64 is required; do not use amd64v3.' >&2; exit 1; }
case "$ID:$VERSION_ID" in
    ubuntu:24.04) default_version=1.3.2+hybrid0.1.0-1 ;;
    ubuntu:26.04) default_version=1.3.2+hybrid0.1.0-1+ubuntu26.04 ;;
    *) echo 'Use native Ubuntu 24.04 or 26.04 amd64; never relabel another system.' >&2; exit 1 ;;
esac
mkdir -p "$out"
pkgversion=${HYBRID_DEB_VERSION:-$default_version}
dpkg --validate-version "$pkgversion"
: "${SOURCE_DATE_EPOCH:=$(git -C "$repo" log -1 --format=%ct)}"
export SOURCE_DATE_EPOCH
# Use the upstream conservative x86-64-v2 toolchain rather than -march=native.
export RUSTFLAGS="-C target-cpu=x86-64-v2"
export CFLAGS="-march=x86-64-v2 -mtune=generic" CXXFLAGS="-march=x86-64-v2 -mtune=generic"
export CMAKE_TOOLCHAIN_FILE="$repo/cmake/x86-64-v2-toolchain.cmake"
export VOXTYPE_VARIANT=baseline
# Inspect the real symbol table before stripping the packaged copy.
export CARGO_PROFILE_RELEASE_STRIP=none
CARGO_TARGET_DIR=$(realpath -m "${CARGO_TARGET_DIR:-$repo/target}")
export CARGO_TARGET_DIR
HYBRID_SHERPA_CACHE=$(realpath -m "${HYBRID_SHERPA_CACHE:-$CARGO_TARGET_DIR/hybrid-sherpa}")
export SHERPA_ONNX_LIB_DIR="$HYBRID_SHERPA_CACHE/asr-lib"
unset SHERPA_ONNX_ARCHIVE_DIR
cd "$repo"
bash contrib/hybrid-model/prepare-runtime.sh "$HYBRID_SHERPA_CACHE"
cargo build --locked --release --package voxtype --features hybrid-asr --bin voxtype --bin voxtype-zipformer
daemon="$CARGO_TARGET_DIR/release/voxtype"
worker="$CARGO_TARGET_DIR/release/voxtype-zipformer"
nm --defined-only "$daemon" > "$scratch/daemon-symbols"
nm --defined-only "$worker" > "$scratch/worker-symbols"
grep -Eq '[[:space:]]main$' "$scratch/daemon-symbols" || { echo 'Cannot inspect stripped daemon' >&2; exit 1; }
if grep -Eq '[[:space:]]SherpaOnnx(CreateOnlineRecognizer|DecodeOnlineStream)$' "$scratch/daemon-symbols"; then
    echo 'ASR native runtime linked into Whisper daemon; refusing to distribute.' >&2; exit 1
fi
grep -Eq '[[:space:]]SherpaOnnxDecodeOnlineStream$' "$scratch/worker-symbols" || {
    echo 'ASR worker implementation missing or binary already stripped.' >&2; exit 1; }
if grep -Eiq 'espeak|piper_phonem|[[:space:]]whisper_init' "$scratch/worker-symbols"; then
    echo 'Unwanted Whisper or TTS code linked into the ASR worker.' >&2; exit 1
fi
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
core="$scratch/voxtype-hybrid"
plugin="$scratch/fcitx5-voxtype-hybrid"
for component in overlay fcitx5; do
    dir="$scratch/build-$component"
    cmake -S "$repo/contrib/hybrid-$component" -B "$dir" -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/usr -DCMAKE_INSTALL_LIBDIR="lib/$multiarch" -DBUILD_TESTING=ON
    cmake --build "$dir" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-2}"
    ctest --test-dir "$dir" --output-on-failure
    stage=$core
    [[ $component != fcitx5 ]] || stage=$plugin
    DESTDIR="$stage" cmake --install "$dir" --strip
done

install -Dm755 "$daemon" "$core/usr/bin/voxtype-hybrid"
install -Dm755 "$worker" "$core/usr/bin/voxtype-hybrid-zipformer"
strip --strip-unneeded "$core/usr/bin/voxtype-hybrid" "$core/usr/bin/voxtype-hybrid-zipformer"
install -Dm644 packaging/hybrid/voxtype-hybrid.service "$core/usr/lib/systemd/user/voxtype-hybrid.service"
# Ubuntu's minimized rootfs may exclude all of /usr/share/doc. The usable
# example is program data there too; retain the historical documentation copy.
install -Dm644 packaging/hybrid/example.toml "$core/usr/share/voxtype-hybrid/examples/hybrid.toml"
install -Dm644 packaging/hybrid/example.toml "$core/usr/share/doc/voxtype-hybrid/examples/hybrid.toml"
install -Dm644 docs/hybrid-asr-zh.md "$core/usr/share/doc/voxtype-hybrid/README.zh-CN.md"
ln -s README.zh-CN.md "$core/usr/share/doc/voxtype-hybrid/hybrid-asr-zh.md"
install -Dm644 docs/hybrid-asr-ivybridge-zh.md "$core/usr/share/doc/voxtype-hybrid/hybrid-asr-ivybridge-zh.md"
install -Dm644 docs/hybrid-asr-test-zh.md "$core/usr/share/doc/voxtype-hybrid/hybrid-asr-test-zh.md"
install -Dm644 THIRD_PARTY.md "$core/usr/share/doc/voxtype-hybrid/THIRD_PARTY.md"
{
    printf 'git_commit=%s\n' "$(git -C "$repo" rev-parse HEAD)"
    printf 'target_os=%s\ntarget_codename=%s\ndpkg_arch=%s\nrust_target_cpu=x86-64-v2\n' "$PRETTY_NAME" "$VERSION_CODENAME" "$(dpkg --print-architecture)"
    "${CXX:-c++}" --version | head -n 1
    rustc --version
    dpkg-query -W -f='${binary:Package}=${Version}\n' libc6 libgtk-3-dev libgtk-layer-shell-dev libfcitx5core-dev
} > "$core/usr/share/doc/voxtype-hybrid/BUILD-INFO"
for notice in contrib/hybrid-model/LICENSE* contrib/hybrid-model/NOTICE*; do
    install -Dm644 "$notice" "$core/usr/share/doc/voxtype-hybrid/licenses/$(basename "$notice")"
done
install -Dm644 contrib/hybrid-model/README.md "$core/usr/share/doc/voxtype-hybrid/MODEL.zh-CN.md"


for pkg in voxtype-hybrid fcitx5-voxtype-hybrid; do
    stage="$scratch/$pkg"
    install -Dm644 LICENSE "$stage/usr/share/doc/$pkg/copyright"
    mkdir -p "$stage/DEBIAN"
    if [[ $pkg == voxtype-hybrid ]]; then
        bins=("$stage/usr/bin/voxtype-hybrid" "$stage/usr/bin/voxtype-hybrid-zipformer" "$stage/usr/bin/voxtype-hybrid-overlay")
        description='Offline streaming dictation with opt-in DeepSeek ASR and a Wayland preview'
        depends_extra="ca-certificates, fcitx5-voxtype-hybrid (= $pkgversion)"
    else
        bins=("$stage/usr/lib/$multiarch/fcitx5/libvoxtypehybrid.so")
        description='Fcitx5 focus-guarded preedit and commit bridge for Voxtype Hybrid'
        depends_extra='fcitx5'
    fi
    args=()
    for bin in "${bins[@]}"; do
        test -f "$bin" || { echo "Expected installed ELF: $bin" >&2; exit 1; }
        args+=("-e$bin")
    done
    # Read shlibs/symbols from the actual Ubuntu build image. Never guess t64 ABI names.
    deps=$(dpkg-shlibdeps -O "${args[@]}" | sed -n 's/^shlibs:Depends=//p')
    test -n "$deps"
    {
        printf 'Package: %s\nVersion: %s\nArchitecture: amd64\n' "$pkg" "$pkgversion"
        printf 'Section: sound\nPriority: optional\nMaintainer: rice-awa <noreply@users.noreply.github.com>\n'
        printf 'Homepage: https://github.com/rice-awa/voxtype\n'
        printf 'Installed-Size: %s\n' "$(du -sk "$stage/usr" | cut -f1)"
        printf 'Depends: %s, %s\n' "$depends_extra" "$deps"
        printf 'Description: %s\n' "$description"
    } > "$stage/DEBIAN/control"
    (cd "$stage" && find usr -type f -print0 | LC_ALL=C sort -z | xargs -0 md5sum) > "$stage/DEBIAN/md5sums"
    dpkg-deb --root-owner-group -Zxz -z5 --build "$stage" "$out/${pkg}_${pkgversion}_amd64.deb"
done
packaging/hybrid/check-debs.sh "$out/voxtype-hybrid_${pkgversion}_amd64.deb" "$out/fcitx5-voxtype-hybrid_${pkgversion}_amd64.deb"
(cd "$out" && sha256sum -- "voxtype-hybrid_${pkgversion}_amd64.deb" "fcitx5-voxtype-hybrid_${pkgversion}_amd64.deb" > SHA256SUMS)
printf 'Packages: %s\n' "$out"
