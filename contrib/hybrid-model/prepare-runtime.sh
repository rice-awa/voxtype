#!/bin/bash
# Build Linux x86_64 ASR-only bridge. Set SHERPA_ONNX_LIB_DIR=$cache/asr-lib before Cargo.
# The crate's default monolithic prebuilt C API also pulls unused TTS engines
# into executables. Recompile that one upstream translation unit with TTS OFF;
# all native ASR/ONNX implementation archives remain byte-identical upstream files.
set -euo pipefail
cache=${1:?usage: prepare-runtime.sh BUILD_CACHE_DIRECTORY}
mkdir -p "$cache"
cd "$cache"
cache=$PWD
mkdir -p downloads
work=$(mktemp -d "$cache/.asr.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

fetch() {
    local name=$1 sum=$2 url=$3 file="$cache/downloads/$1"
    if ! printf '%s  %s\n' "$sum" "$file" | sha256sum --check --status 2>/dev/null; then
        curl --fail --silent --show-error --location --retry 2 \
            --proto '=https' --proto-redir '=https' -o "$work/$name.part" "$url"
        printf '%s  %s\n' "$sum" "$work/$name.part" | sha256sum --check --status
        mv -- "$work/$name.part" "$file"
    fi
}
gh=https://codeload.github.com
name=sherpa-onnx-v1.12.35-linux-x64-static-lib.tar.bz2
fetch "$name" 41fb16ba5366da9dd5d57f18d09781688792a7a5e4b8a5a0c503bdde25238a61 \
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.12.35/$name"
fetch sherpa-src.tar.gz b0388098c09fec7c178cd86df3a16ff0478a2888d571c4d1c1ac196096d9b920 \
    "$gh/k2-fsa/sherpa-onnx/tar.gz/refs/tags/v1.12.35"
fetch json.hpp aaf127c04cb31c406e5b04a63f1ae89369fccde6d8fa7cdda1ed4f32dfc5de63 \
    https://raw.githubusercontent.com/nlohmann/json/v3.12.0/single_include/nlohmann/json.hpp
fetch ort.zip 93a52b9d93a0932259a03090291be861ba21ad4b1b58057d3a0f57a4c4108671 \
    https://github.com/csukuangfj/onnxruntime-libs/releases/download/v1.23.2/onnxruntime-linux-x64-static_lib-1.23.2-glibc2_17.zip
fetch decoder.tgz 85ca462535592541eb5ba6d21843009cf34738f51b28b71f84882a3694b528bf \
    "$gh/k2-fsa/kaldi-decoder/tar.gz/refs/tags/v0.2.11"
fetch fst.tgz c4b701a23a400bda8032586b02c7e0d5e813a765832df60c23e6df9e62b010f4 \
    "$gh/k2-fsa/kaldifst/tar.gz/refs/tags/v1.7.17"
fetch fbank.tgz 9176cc66fc7ce1edf85cf355b06e320c57db6297df74277f575183468893cf61 \
    "$gh/csukuangfj/kaldi-native-fbank/tar.gz/refs/tags/v1.22.3"
fetch openfst.tgz 5c98e82cc509c5618502dde4860b8ea04d843850ed57e6d6b590b644b268853d \
    "$gh/csukuangfj/openfst/tar.gz/refs/tags/sherpa-onnx-2024-06-19"
fetch eigen.tgz b93c667d1b69265cdb4d9f30ec21f8facbbe8b307cf34c0b9942834c6d4fdbe2 \
    https://gitlab.com/libeigen/eigen/-/archive/3.4.1/eigen-3.4.1.tar.gz
cd "$work"
for file in sherpa-src.tar.gz decoder.tgz fst.tgz fbank.tgz openfst.tgz eigen.tgz "$name"; do
    tar --no-same-owner --no-same-permissions -xf "$cache/downloads/$file"
done
mkdir -p nlohmann
cp "$cache/downloads/json.hpp" nlohmann/json.hpp
unzip -qo "$cache/downloads/ort.zip" '*/include/*'
# Match libstdc++ old string ABI used by upstream's manylinux static libraries.
"${CXX:-c++}" -std=c++17 -O2 -D_GLIBCXX_USE_CXX11_ABI=0 -fPIC -ffunction-sections -fdata-sections \
    -I . -I sherpa-onnx-1.12.35 -I onnxruntime-linux-x64-static_lib-1.23.2-glibc2_17/include \
    -I kaldi-decoder-0.2.11 -I kaldifst-1.7.17 -I kaldi-native-fbank-1.22.3 \
    -I openfst-sherpa-onnx-2024-06-19/src/include -I eigen-3.4.1 \
    -DSHERPA_ONNX_ENABLE_TTS=0 -DSHERPA_ONNX_ENABLE_SPEAKER_DIARIZATION=0 \
    -c sherpa-onnx-1.12.35/sherpa-onnx/c-api/c-api.cc -o c-api.o
mkdir asr-lib
for lib in sherpa-onnx-core kaldi-decoder-core sherpa-onnx-kaldifst-core sherpa-onnx-fstfar \
           sherpa-onnx-fst kaldi-native-fbank-core kissfft-float onnxruntime ssentencepiece_core; do
    cp "sherpa-onnx-v1.12.35-linux-x64-static-lib/lib/lib$lib.a" asr-lib/
done
ar crs asr-lib/libsherpa-onnx-c-api.a c-api.o
# The upstream Rust build.rs lists these -l entries unconditionally. Empty ar
# indexes carry no code, satisfy -l, and make any unexpected TTS reference fail.
for lib in piper_phonemize espeak-ng ucd; do ar crs "asr-lib/lib$lib.a"; done
# Save only vetted libraries, not the input monolith, in the path handed to Cargo.
mkdir -p "$cache/asr-lib"
cp asr-lib/*.a "$cache/asr-lib/"
printf 'ASR-only native libraries ready. Export SHERPA_ONNX_LIB_DIR=%s/asr-lib\n' "$cache"
