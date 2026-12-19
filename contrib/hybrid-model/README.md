# 在线中英文模型

本模块只处理本地 CPU 推理。不会启动 Python 服务、访问麦克风、写录音，或向网络传送音频。模型只在显式运行 setup 时下载；识别时离线验证并加载一次，后续每次录音新建解码流。

- [官方在线模型说明](https://k2-fsa.github.io/sherpa/onnx/pretrained_models/online-transducer/zipformer-transducer-models.html)：2023-02-20 中英双语 streaming Zipformer transducer，16 kHz / 80 维，encoder、decoder、joiner 三者使用 INT8。
- [模型作者发布的固定快照](https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20/tree/98590b7ed6443e77b714204da2757d75e1a642f4)：只取上述 ONNX 和 tokens.txt，约 189 MiB。校验数据见 `src/hybrid/local.rs`。未随 deb 再分发模型。
- [sherpa-onnx v1.12.35](https://github.com/k2-fsa/sherpa-onnx/releases/tag/v1.12.35)：官方 Rust 封装与同版本原生 CPU 静态库。Linux amd64 可在构建前使用 `prepare-runtime.sh BUILD_CACHE` 校验所有下载、从上游源码重新编译关闭 TTS 的官方 C API 桥接层，然后设定 `SHERPA_ONNX_LIB_DIR="$BUILD_CACHE/asr-lib"`（绝对路径）。发布包必须使用此路径，不能采用 crate 默认的含 TTS 单体库。构建需要 Bash、curl、GNU tar、unzip、C++17、ar、sha256sum。

只用模型作者公开音频复现（不使用本机麦克风，不调用云端）：

```sh
# MODEL_DIR 必须已包含经过 setup 校验的四个文件；以下 WAV 不属于安装文件。
curl --fail --location --output /tmp/voxtype-public-0.wav \
  'https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20/resolve/98590b7ed6443e77b714204da2757d75e1a642f4/test_wavs/0.wav'
printf '%s  %s\n' 7d93384ca14702cc584a7a33fe2fed92e89e708549161cb12ea38c916882103b /tmp/voxtype-public-0.wav | sha256sum -c -
VOXTYPE_TEST_ZIPFORMER_DIR="$MODEL_DIR" \
VOXTYPE_TEST_ZIPFORMER_WAV=/tmp/voxtype-public-0.wav \
cargo test --features hybrid-asr public_wav_incremental_decode -- --ignored --nocapture
```

测试按 80 ms 分块，验证有增量结果、释放后冲刷剩余上下文、长停顿不丢上句、第二次会话不继承文字；只报告时间与条数，不打印音频或转写内容。80 ms 是喂入节拍，不是首字延迟保证。

引擎许可见 [Apache-2.0](LICENSE.sherpa-onnx)，第三方原生依赖见 [许可与声明](NOTICE-SHERPA-DEPENDENCIES.txt)。

实测边界：云端 Linux amd64、4 个推理线程、离线按 80 ms 分块喂入发布者的 0.wav / 1.wav。在两段 10.05 s / 5.10 s 音频中分别产生 16 / 9 个变化的 partial，首个变化出现在音频位置 1.12 s / 1.44 s。这个数字包含样本前导静音和模型解码上下文，不是从说话到界面的实测延迟，也不能据此承诺 500 ms 首字。右上下文补零仅用于本地解码冲刷，不会传入云端。

### 旧款 Intel 笔记本的指令集检查

Ivy Bridge有 AVX，没有 AVX2、BMI2 或 FMA3。选择普通 `amd64` 包，不要选 Ubuntu 的可选 `amd64v3` 变体。包使用 x86-64-v2；Whisper 的 GGML 不按构建机器的 CPU 优化；独立模型进程中的 [ONNX Runtime](https://github.com/microsoft/onnxruntime/blob/v1.23.2/onnxruntime/core/mlas/lib/platform.cpp#L309-L389) 会按 CPU 特性选择计算内核。最终以实际打包的 ELF 运行结果为准。

复现兼容性检查时，在隔离的 amd64 构建环境中安装 `qemu-user` 和 C 编译器。使用上面的公开 0.wav 及已经安装的模型，不要用个人录音：

```sh
python3 contrib/hybrid-model/ivybridge-smoke.py \
  /usr/bin/qemu-x86_64 / /usr/bin/voxtype-hybrid "$MODEL_DIR" /tmp/voxtype-public-0.wav
```

这个检查先验证虚拟 CPU 真的允许运行 AVX、拒绝 AVX2/BMI2/FMA3，再用发布包的程序打开模型并验证真实增量和最终转写；它不使用麦克风或云端 API，也不代表实际笔记本的推理速度或 KDE 桌面验证。
