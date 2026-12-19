# Hybrid ASR 验收与复现

**安全边界**：所有自动化输入都是公开模型作者的 WAV 或本地合成的样本；HTTP 错误场景只走本地测试端点，不使用真实 API Key，不上传测试者的语音。不要用“CI 通过”代替 Plasma 或具体应用的实测。

| 边界 | 怎么验证 |
|---|---|
| WAV、分段、异常回退、取消 | 带 `hybrid-asr` 的 Cargo 测试检查 PCM/WAV、超长录音分段及 Mock 响应。主动取消、超时、空文本或部分分段失败不能导致第二次提交。 |
| 真实在线解码 | 按[模型说明](../contrib/hybrid-model/README.md)喂入作者的公开 WAV；每 80 ms 输入新块，不重跑历史。保持会话直到松键，检查先有 partial、最后有定稿，再开第二个独立会话。 |
| 插件和焦点 | CTest 中在真实 Fcitx Core 上用合成 InputContext 检查预编辑、UTF-8、换焦点、敏感框、取消和重复提交；Unix socket 另测。 |
| 字幕窗口 | GTK 协议测试检查转录/音量/成功/失败/清理。支持无头 Sway 的环境运行 Wayland 层协议烟测：看底部锚点、键盘交互为零、空输入区域，不把普通窗口当替代。 |
| 程序和安装包 | [构建脚本](../packaging/hybrid/build-debs.sh)编译带功能开关的程序与插件，检查两个包的安装路径、依赖、最高 glibc 符号版本和 CLI。 |
| 旧配置、旧会话 | 不启用 Hybrid 的配置仍走原版引擎；两个包不写入用户目录、不启用服务，撤销试用不需要删掉个人数据。 |

## 当前能证明什么

在隔离的 Linux 云端，使用模型作者公开数据，80 ms 为一块，真实中英文在线解码测试观察到两段录音分别在 **1.12 秒 / 1.44 秒的音频位置**首次产生不同于空串的文本，分别产生 **16 / 9 次**文本变化。它回答“模型输入到哪一块才有首字”，不是麦克风到屏幕的延迟。**这两个样本没有达到 500 ms 首字目标。** 不凭空填报快捷键响应、空闲 CPU、60 FPS、网络响应或松键后首屏时间。

在 Ubuntu 24.04.5 / amd64 / glibc 2.39 的隔离系统实际编译了 Fcitx5 5.1.7 插件和 GTK 3.24.41 / gtk-layer-shell 0.8.2 字幕程序。插件协议、真实 Fcitx Core 上的模拟焦点用例、字幕协议均通过。云端拒绝建立 Unix 域套接字（包括请求更高权限后的重试），所以该环境的真实桥接 socket 测试和 Wayland 会话不计为通过；CI 会强制执行这些检查。

## 可复现的构建门槛

还要测试**安装后的生产程序**：单独的识别器测试不能发现 Whisper 与 ONNX 在不同链接方式下的冲突。CI 在无声卡、全新临时用户目录中实际启动带公开模型的守护进程，检查独立的识别进程已经就绪、没有 Fcitx 目标时拒绝录音、退出时清掉就绪标记。设备有真实麦克风时该用例拒绝执行；它不代替桌面实测。公开 WAV 的增量识别测试现在属于 `voxtype-zipformer` 可执行文件目标。

在对应 Ubuntu 24.04 或 26.04 标准 amd64 环境（依赖见 CI）运行：

```bash
export HYBRID_SHERPA_CACHE="$PWD/.build/sherpa"
bash contrib/hybrid-model/prepare-runtime.sh "$HYBRID_SHERPA_CACHE"
export SHERPA_ONNX_LIB_DIR="$HYBRID_SHERPA_CACHE/asr-lib"
cargo fmt --all --check
cargo clippy --locked --all-targets --package voxtype --features hybrid-asr --no-deps
cargo test --locked --package voxtype --features hybrid-asr
packaging/hybrid/build-debs.sh /tmp/hybrid-debs
(cd /tmp/hybrid-debs && sha256sum -c SHA256SUMS)
```

上面的命令是复现说明，不表示每次推送都已通过。CI 的 `Hybrid ASR · Ubuntu amd64` 只构建 Fork 的 `feature/hybrid-asr`，不替用户发布。GitHub Actions 日志包含完整的测试及原生入包检查结果。宿主不允许 Unix 域套接字时不能据此宣布 IPC、桌面或 Mock 网络用例通过。

## 本机验收表（未在用户桌面实测）

分别在 **Kubuntu / Plasma 6 Wayland** 的 Kate、Konsole、Firefox、Chromium、VS Code、另一款 Electron 应用、Qt6 和 GTK 应用执行。记录应用版本、输入法前端、预览模式与结果；不要录制或共享私密字段。原生 Ubuntu 构建、模拟 Ivy Bridge 指令集和 KWin 版本核对，都不等于已经跑过实体设备上的 Plasma 6 完整链路。更多细节见 [旧款 CPU 兼容性说明](hybrid-asr-ivybridge-zh.md)。

1. 在两个新建的空文档 A、B 里测试：在 A 开始录一句中英混合短句，观察预编辑；松键后只能在 A 出现一次正式文本。
2. A 录到一半切到 B；等待结果或松键。A 不应留下预编辑，B 不得收到任何字符。再试松键等结果时换窗、关闭 A 和重启 Fcitx5。
3. 在已有未提交拼音的编辑框上开始；原组合必须保留。仅用**空白的测试密码框**验证拒绝录音，不要说真实口令。
4. 在普通编辑框切到 overlay，验证字幕不抢焦点、点击能穿透、字体缩放正确。再运行 `preview toggle`，下一条录音检查另一个模式。
5. 先关闭云，测试连读、短停顿、快速松键、取消及相邻录音；再自愿配密钥检查一次云端定稿。云端提交后取消不能保证服务商撤回收到的音频。
6. 若要报告性能，分别记下机器/CPU、模型、应用、输入法、首次/热启动、音频时长、网络、重复测量的样本量；屏幕录像与音频对齐后再报告可见首字和定稿延迟。

真实 DeepSeek 账户请求、实际麦克风、KDE/应用兼容、端到端延迟和帧率都需要独立真机验证。
