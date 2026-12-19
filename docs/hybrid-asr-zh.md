# Voxtype Hybrid：边说边看，松键定稿

这个分支为 KDE Plasma / Wayland 增加了一条可选的语音输入路径。说话时，16 kHz 单声道音频送入本机的中英双语 Zipformer；同一次录音也保留在内存里。**默认完全在本地识别**。明确开启 DeepSeek 后，松键才把这次录音发送给 API，等待最终文字；超时或失败就用本地结果。没有按键输入临时文字，也不靠模拟退格来改写编辑器内容。

- [Fork](https://github.com/rice-awa/voxtype) · [开发分支](https://github.com/rice-awa/voxtype/tree/feature/hybrid-asr) · [发行下载](https://github.com/rice-awa/voxtype/releases) · [示例配置](../packaging/hybrid/example.toml)
- 起点：上游 `peteonrails/voxtype:dev`，`2b5eca094089a4e02d8e496922467d1eb2e09194`。不改变上游默认识别引擎。
- 安装目标：Ubuntu/Kubuntu **24.04 或 26.04，标准 amd64**（x86-64-v2 或更新的 CPU，不要求 AVX2）。需要 Wayland；**所有模式都需要 Fcitx5 插件验证输入焦点**；光标预编辑还需要应用支持 client preedit。其他发行版可从源码构建，此处不承诺二进制兼容。

**旧款 x86-64 CPU：** 请先看[安装与兼容性说明](hybrid-asr-ivybridge-zh.md)。

## 1. 安装，不覆盖原版

下载与你系统匹配的两个 `.deb` 和该组 `SHA256SUMS`（26.04 文件名含 `+ubuntu26.04`；不要把 24.04 和 26.04 的包混装），放在一个空目录运行：

```bash
sha256sum -c SHA256SUMS
sudo apt install ./voxtype-hybrid_*_amd64.deb ./fcitx5-voxtype-hybrid_*_amd64.deb
install -d -m 700 ~/.config/voxtype
example=/usr/share/voxtype-hybrid/examples/hybrid.toml
# 首个 24.04 预览包的示例放在文档目录。
[ -r "$example" ] || example=/usr/share/doc/voxtype-hybrid/examples/hybrid.toml
cp -n "$example" ~/.config/voxtype/hybrid.toml
voxtype-hybrid --config "$HOME/.config/voxtype/hybrid.toml" hybrid-model list
voxtype-hybrid --config "$HOME/.config/voxtype/hybrid.toml" hybrid-model install
```

模型约 **189 MiB**（4 个文件），不在安装包内。首次下载需要网络；下载器检查大小和 SHA-256，已经校验的文件不必重复下载；发现已有文件损坏时，确认要替换再用 `hybrid-model install --force`；它仍会跳过已校验通过的文件。模型安装后，本地模式无需联网。不要使用仅支持离线整句识别的模型替换在线模型。

本包的命令叫 `voxtype-hybrid`，上游源码构建出来的同一个程序叫 `voxtype`。它们能同时安装，但**不能同时运行两个守护进程**。本包不会启用 Voxtype 用户服务、改快捷键、下载模型或替换原有 `~/.config/voxtype/config.toml`。已安装的 `voxtype-hybrid` 默认读取独立的 `~/.config/voxtype/hybrid.toml`，不会把录音命令发给上游守护进程；已有热键和音频配置可以手工合入，不要整份覆盖。升级时用同样的 `apt install ./两个新包`；新版示例在 `/usr/share/doc`，不会覆盖个人修改。

## 2. 第一次试录

1. 确认在 **Plasma Wayland** 会话中。用 Fcitx5 作为输入法，在 KDE 的「虚拟键盘」选择 Fcitx 5（如系统使用该入口）；安装插件后重新登录或用 Fcitx5 自己的重启功能。不要重新启动整台机器来试每次配置改动。
2. 如原 `voxtype.service` 正在运行，先记下其启用状态，试用期间用 `systemctl --user stop voxtype.service` 停止它。手工启动的原守护进程也要先退出。
3. 运行 `systemctl --user daemon-reload`、`systemctl --user start voxtype-hybrid.service`。先不要启用开机启动。用 `systemctl --user status voxtype-hybrid.service` 检查状态。
4. 在 KDE 系统设置 → 快捷键，给命令 `voxtype-hybrid record toggle` 分配一个不冲突的快捷键。打开 Kate 的空白普通文本框，按一次开始、再按一次结束。想「按住说、松开结束」，可沿用你已经配置好、有权限的 Voxtype 内置按住热键；也可在能分别绑定按下/松开的工具里绑定 `voxtype-hybrid record start` / `voxtype-hybrid record stop`。KDE 的普通命令快捷键只触发一次，不应把它说成松键触发。
5. 要取消，用 `voxtype-hybrid record cancel`（可绑到独立快捷键）。录音时取消不会发起云端请求；已经提交给服务端的请求无法保证撤回。不要为了试用而给程序或整个用户组开放原始键盘权限。

## 3. 两种预览

| 设置 | 预期效果 |
|---|---|
| `auto` | 优先在光标位置显示带下划线的预编辑；应用不支持时尝试底部字幕。 |
| `fcitx5` | Fcitx5 的 client preedit。临时文字不是已提交的文档内容。 |
| `overlay` | GTK layer-shell 底部字幕和实际输入音量波形。窗口不要求键盘焦点，不接收鼠标。 |
| `none` | 不显示实时预览；是否能最终提交仍取决于目标是否安全。 |

```bash
voxtype-hybrid --config "$HOME/.config/voxtype/hybrid.toml" preview set overlay
voxtype-hybrid --config "$HOME/.config/voxtype/hybrid.toml" preview toggle
voxtype-hybrid --config "$HOME/.config/voxtype/hybrid.toml" preview status
```

切换保存在相同目录的 `hybrid.toml.preview-mode` 中，**下一次录音**生效。应用没报告可靠的输入上下文、有未完成拼音、焦点改变、插件重启或超时，不能当成“还是刚才那个编辑框”。宁可不自动提交，也不要向刚切过去的窗口打字。字幕窗口本身是独立进程，但本版在打开麦克风前仍须由 Fcitx5 确认当前输入目标；完全没有 Fcitx5 时所有模式都拒绝开始，不能当作任意输入法的通用听写工具。密码框不要试录。如果应用没有正确上报敏感字段，软件无法推知该字段实际用途。

## 4. 自愿开启 DeepSeek

DeepSeek 的[官方语音识别接口](https://api-docs.deepseek.com/zh-cn/guides/asr/)不提供流式结果，限制每次 120 秒和 8 MiB；本地的实时字幕不来自它。编辑 `~/.config/voxtype/hybrid.toml`，把 **`[hybrid.cloud]`** 内的 `enabled` 改成 `true`。这意味着**每次完成录音时整段语音会发送给 DeepSeek**；长录音在较安静的位置依次切分，每段不超过 115 秒；任一段失败就采用整段本地结果，不把远端半句乱拼到本地正文。可能产生费用，不会对同一段自动重试。只改这一项，不要把密钥粘到 TOML、终端命令、日志或工单里。

systemd 用户服务可读私有环境文件：

```bash
(umask 077; touch ~/.config/voxtype/hybrid.env)
chmod 600 ~/.config/voxtype/hybrid.env
"${EDITOR:-nano}" ~/.config/voxtype/hybrid.env
```

在编辑器中只写一行 `DEEPSEEK_API_KEY=你的密钥` 并保存，然后执行 `systemctl --user restart voxtype-hybrid.service`。原来已经打开的 systemd 用户服务不会继承某个终端里临时 `export` 的变量。小于 100 毫秒的短按或纯数字静音直接丢弃，不上传也不提交。缺少密钥、返回空结果、限流、断网或超时均应回退；示例的 5 秒是**整次**云识别的总超时，不是每段各等 5 秒。单次录音默认有 15 分钟内存保护上限，触及上限会取消整次录音而非自动上传；很长的口述请分次完成。关闭上传只需改回 `enabled = false` 并重启。模型下载与云识别是分开的：下载模型不会上传音频。

## 5. 排错与回退

- **没有本地文字**：运行 `hybrid-model list` 检查模型；查麦克风、快捷键和用户服务。不要一开始就启用云端。先在 Kate 新建普通文本文件，不要用密码栏测试。如果自定义了 `model_dir`，请选本人拥有、不可被其他用户写入、路径上没有软链接的目录。
- **有字幕但文字没落进编辑器**：确认 Fcitx5 对这款应用生效、插件与主程序版本相同，录音到定稿期间不要切窗口。Firefox、Chromium/Electron、Qt 和 GTK 可以使用不同的输入法前端；不要用模拟退格或全局粘贴绕过焦点检查。
- **悬浮窗没出现**：运行 `echo "$XDG_SESSION_TYPE"`，应为 `wayland`。需要 compositor 支持 `zwlr_layer_shell_v1`；本程序不会退回到一个能抢焦点的普通 X11 窗口。
- **日志**：`journalctl --user -u voxtype-hybrid.service -b`。分享前检查并遮掉个人路径、窗口名或服务凭据；不要开启详细日志录入真实隐私语音。
- **恢复原版**：`systemctl --user disable --now voxtype-hybrid.service`，恢复原快捷键，按原来的状态启动 `voxtype.service`。`voxtype-hybrid` 只在独立配置明确启用 Hybrid 时运行；要重新用旧引擎，启动原版 `voxtype`，不必改回上游配置。不需要就 `sudo apt remove voxtype-hybrid fcitx5-voxtype-hybrid`；模型、环境文件、个人配置不自动删除，不要删除整个 Voxtype 目录。

## 开发与验证

为什么识别器分成两个进程：原版 Whisper 和 sherpa/ONNX 的 C++ 运行库不应混进同一个地址空间。安装包通过私有管道让 `voxtype-hybrid-zipformer` 负责本地模型，守护进程继续管理录音；不是额外录一次，也不需要 Python 服务。

为什么字幕用 GTK3：上游 OSD 传的是音量帧，不是私密转录通道。本版不把文字加到该广播；独立进程显示字幕，用系统自带的 GTK3 + gtk-layer-shell。Ubuntu 24.04 仓库提供 gtk-layer-shell 0.8.2，没有 GTK4 layer-shell 开发包；该发行版的 LayerShellQt 依赖 Qt5，并非 Qt6。

Ubuntu 24.04 amd64 的依赖和步骤见 [只读权限的构建工作流](../.github/workflows/hybrid-asr-check.yml)。主命令是 `packaging/hybrid/build-debs.sh /绝对路径/输出目录`。它构建真正启用 `hybrid-asr` 的二进制及两个原生组件，运行 CTest，计算运行库依赖，检查 ABI，测试包内 CLI，写出 `SHA256SUMS`。这项工作流不推标签或发布 Release。不带 `--features hybrid-asr` 的上游构建不拉入 sherpa-onnx。

完整功能不能靠构建成功证明。见[验收记录及手测表](hybrid-asr-test-zh.md)。在你的设备上验证时，先离线、只用测试句，观察正式文本只出现一次，再在有费用预期时测试云端。
