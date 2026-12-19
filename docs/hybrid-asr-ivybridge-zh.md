# Kubuntu 26.04.1 · 旧款 x86-64 兼容指南

**适用范围：** Kubuntu 26.04.1 标准 amd64，KDE Plasma 6 Wayland 与 Fcitx5。适用于支持 x86-64-v2、没有 AVX2 的旧款 CPU；识别走 CPU，不需要 CUDA、Vulkan 或独显。虚拟机测试不等同于实体设备上的音频、图形和桌面验收。

1. 下载同一组名称含 **`+ubuntu26.04_amd64.deb`** 的主包、Fcitx5 插件和该组校验清单，放到空目录。先校验，再用 APT 同时安装两个包。不要混用 24.04 包或 `amd64v3` 软件环境。
2. 按[安装指南](hybrid-asr-zh.md#1-安装不覆盖原版)复制示例、下载模型，再启动独立服务。示例将 `[hybrid] threads = 2` 作为双核机器的**试用起点**，不是实测最优值。先保持云端关闭，检查纯本地录入和取消。如果录音时占用过高，再试 1 线程；分别测，不要按云端虚拟机的墙钟推算本机性能。
3. 在系统设置中确认 Wayland/Fcitx5，先在 Kate 空文档测试；录音中切到另一个窗口，不应有误输入。遇到不支持预编辑的普通文本框可用叠加预览，但没有可靠 Fcitx 焦点时应拒绝录音。若遇到图形/输入法问题，先保留原 Voxtype 安装，按[设备验收表](hybrid-asr-test-zh.md)排查，不要把设置全改成 X11。

**版本与证据怎么读。** [Kubuntu 26.04.1 官方 ISO 清单](https://cdimage.ubuntu.com/kubuntu/releases/26.04.1/release/kubuntu-26.04.1-desktop-amd64.manifest)中的 `kwin-wayland`、`plasma-desktop`、`plasma-workspace` 均为 `4:6.6.6-0ubuntu0.1`。普通更新源可能提供更新的版本：不要为了安装输入工具给你的桌面降级。构建在目标发行版原生 SDK 中完成；CI 以 x86-64-v2 编译 Rust 和 C/C++，强制关闭 ggml 的 `-march=native` 和高阶指令，另用限制指令集的 QEMU 运行**真实发布程序和公开 WAV**，不是只看 ELF 架构标签。QEMU 只能测已运行的 CPU 路径，不能验证 实体设备图形输出、实际音频设备或整机功耗。实际运行了哪些检查，以该次发行的验收报告为准。
