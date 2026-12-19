#!/bin/bash
# Inspect and exercise actual payloads; no installation, credentials or microphone.
set -euo pipefail
export LC_ALL=C
source /etc/os-release
case "$ID:$VERSION_ID" in
    ubuntu:24.04) max_glibc=2.39 ;;
    ubuntu:26.04) max_glibc=2.43 ;;
    *) echo "Run ABI checks within the matching supported Ubuntu release." >&2; exit 1 ;;
esac
core=$(realpath -- "${1:?usage: check-debs.sh core.deb addon.deb}")
addon=$(realpath -- "${2:?usage: check-debs.sh core.deb addon.deb}")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
version=$(dpkg-deb -f "$core" Version)
for spec in "voxtype-hybrid:$core" "fcitx5-voxtype-hybrid:$addon"; do
    name=${spec%%:*}; deb=${spec#*:}
    [[ $(dpkg-deb -f "$deb" Package) == "$name" ]]
    [[ $(dpkg-deb -f "$deb" Version) == "$version" ]]
    [[ $(dpkg-deb -f "$deb" Architecture) == amd64 ]]
    dpkg-deb -R "$deb" "$tmp/$name"
    stage="$tmp/$name"
    for path in etc home root usr/bin/voxtype usr/lib/systemd/user/default.target.wants \
        DEBIAN/preinst DEBIAN/postinst DEBIAN/prerm DEBIAN/postrm DEBIAN/triggers; do
        [[ ! -e "$stage/$path" ]] || { echo "Unexpected install side effect: $path" >&2; exit 1; }
    done
    (cd "$stage" && md5sum -c --quiet DEBIAN/md5sums)
    # Ensure payloads on disk are executable on the selected Ubuntu release, not in an unrelated relabelled build.
    while IFS= read -r -d '' elf; do
        readelf -h "$elf" | grep 'Machine:' | grep -q 'Advanced Micro Devices X86-64'
        highest=$(objdump -T "$elf" | sed -nE 's/.*\(GLIBC_([0-9.]+)\).*/\1/p' | sort -Vu | tail -1)
        if [[ -z $highest ]] || ! dpkg --compare-versions "$highest" le "$max_glibc"; then
            echo "Unverified glibc ABI ($highest): $elf" >&2; exit 1
        fi
        if readelf -Wd "$elf" | grep -E 'R(PATH|UNPATH)' | grep -Eq '(/tmp/|/workspace/|/work/|/state/|/root/)'; then
            echo "Build-only runtime search path: $elf" >&2; exit 1
        fi
        libraries=$(ldd "$elf") || { echo "Cannot inspect dynamic dependencies: $elf" >&2; exit 1; }
        if grep -Fq 'not found' <<<"$libraries"; then echo "Unresolved dependency: $elf" >&2; exit 1; fi
        printf '%s: highest GLIBC_%s\n' "$(basename "$elf")" "$highest"
    done < <(find "$stage/usr" \( -name '*.so' -o -path '*/bin/*' \) -type f -print0)
done
bin="$tmp/voxtype-hybrid/usr/bin/voxtype-hybrid"
helper="$tmp/voxtype-hybrid/usr/bin/voxtype-hybrid-zipformer"
[[ -x "$bin" && -x "$helper" && -x "$tmp/voxtype-hybrid/usr/bin/voxtype-hybrid-overlay" ]]
[[ -f "$tmp/fcitx5-voxtype-hybrid/usr/lib/x86_64-linux-gnu/fcitx5/libvoxtypehybrid.so" ]]
[[ -f "$tmp/fcitx5-voxtype-hybrid/usr/share/fcitx5/addon/voxtypehybrid.conf" ]]
mkdir -m700 "$tmp/home" "$tmp/runtime"
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/home/config" XDG_DATA_HOME="$tmp/home/data" XDG_RUNTIME_DIR="$tmp/runtime"
unset DEEPSEEK_API_KEY DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
cfg="$tmp/voxtype-hybrid/usr/share/voxtype-hybrid/examples/hybrid.toml"
# The first Noble preview predates the relocatable example; use its original copy.
if [[ ! -f "$cfg" && $VERSION_ID == 24.04 ]]; then cfg="$tmp/voxtype-hybrid/usr/share/doc/voxtype-hybrid/examples/hybrid.toml"; fi
test -r "$cfg"
# The private child is not a user-facing CLI: an invalid invocation must
# reject silently, not open a default model/microphone or expose a transcript.
rc=0
"$helper" </dev/null >"$tmp/empty-helper-out" 2>"$tmp/empty-helper-err" || rc=$?
[[ $rc == 1 && ! -s "$tmp/empty-helper-out" && ! -s "$tmp/empty-helper-err" ]]
"$bin" --version
"$bin" --config "$cfg" hybrid-model list
"$bin" --config "$cfg" preview status
mkdir -p "$XDG_CONFIG_HOME/voxtype"
cp "$cfg" "$XDG_CONFIG_HOME/voxtype/hybrid.toml"
printf '# original config must remain unchanged\n' > "$XDG_CONFIG_HOME/voxtype/config.toml"
"$bin" preview set overlay
[[ $("$bin" preview status) == overlay ]]
grep -Fxq '# original config must remain unchanged' "$XDG_CONFIG_HOME/voxtype/config.toml"
[[ ! -e "$XDG_CONFIG_HOME/voxtype/config.toml.preview-mode" ]]
test -s "$tmp/voxtype-hybrid/usr/share/doc/voxtype-hybrid/licenses/NOTICE-SHERPA-DEPENDENCIES.txt"
if (( EUID == 0 )); then
    # Use an empty throwaway dpkg database; never install to the build host.
    # This checks file ownership/collisions and reinstalls, not dependency setup.
    stage="$tmp/package-root"
    mkdir -p "$stage"/var/lib/dpkg/{updates,info,parts,triggers} "$stage/home/test/.config/voxtype" "$stage/usr/bin"
    touch "$stage"/var/lib/dpkg/{available,status}
    printf 'original executable\n' > "$stage/usr/bin/voxtype"
    printf 'original config\n' > "$stage/home/test/.config/voxtype/config.toml"
    for _ in first reinstall; do
        dpkg --root="$stage" --log=/dev/null --unpack "$addon" "$core"
    done
    dpkg --root="$stage" --log=/dev/null --remove voxtype-hybrid fcitx5-voxtype-hybrid
    [[ ! -e "$stage/usr/bin/voxtype-hybrid" && ! -e "$stage/usr/bin/voxtype-hybrid-zipformer" &&
       ! -e "$stage/usr/bin/voxtype-hybrid-overlay" && ! -e "$stage/usr/lib/x86_64-linux-gnu/fcitx5/libvoxtypehybrid.so" ]]
    grep -Fxq 'original executable' "$stage/usr/bin/voxtype"
    grep -Fxq 'original config' "$stage/home/test/.config/voxtype/config.toml"
fi
printf '%s\n' 'Debian packages: metadata, files, glibc floor and offline CLI passed.'
