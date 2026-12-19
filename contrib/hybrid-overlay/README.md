# Hybrid 语音悬浮预览（Wayland）

原生 GTK3/gtk-layer-shell 辅助进程，仅显示守护进程通过标准输入发送的临时文本和音量。它不会读取麦克风、键盘、鼠标、选区、剪贴板或编辑器文本，也不会向当前窗口输入任何内容。不支持 layer-shell 时直接退出，不退化为会抢焦点的普通窗口。此程序不持久化、不打印转录。

## 构建及测试

Ubuntu 24.04 构建依赖：`build-essential cmake pkg-config libgtk-3-dev libgtk-layer-shell-dev`；运行库为 `libgtk-3-0t64 libgtk-layer-shell0`。

从仓库根目录执行：

```sh
cmake -S contrib/hybrid-overlay -B build/overlay -DCMAKE_BUILD_TYPE=Release
cmake --build build/overlay
ctest --test-dir build/overlay --output-on-failure
cmake --install build/overlay --prefix "$HOME/.local"
```

可选集成测试（需要 Python 3、Sway 和本机 Unix socket 权限）：

```sh
python3 contrib/hybrid-overlay/headless-smoke.py build/overlay/voxtype-hybrid-overlay
```

测试将 Sway 以软件渲染模式启动在私有临时 `XDG_RUNTIME_DIR` 中，不连接已有显示器、桌面或麦克风。用合成的中英文测试字幕，检查 Wayland 协议确实请求底部 layer surface、没有键盘交互、输入区域为空且可立即关闭。它不能替代实机 Plasma 6 多屏/缩放、应用焦点、鼠标穿透测试。

## 私有标准输入协议

每个会话使用一个新进程。每条命令以 LF 结尾、参数用 TAB 分隔；文本参数为小写十六进制编码的 UTF-8，按普通文本显示而非富文本。空闲时无需启动进程；仅在收到首条有效状态消息后创建可见表面。

| 命令 | 内容 |
|---|---|
| `P<TAB>hex` | 替换实时预览，不累加、不输入 |
| `L<TAB>0..100` | 绘制一个真实麦克风音量采样；不用随机模拟信号 |
| `W` | 保留预览，显示正在精校 |
| `S<TAB>hex` / `F<TAB>hex` | 短暂显示已提交的结果 / 本地回退后隐藏 |
| `E` | 短暂显示固定失败提示，不显示第三方错误 |
| `C` 或 EOF | 立即隐藏并退出（包括取消、敏感焦点、旧会话） |

非法编码、超长命令等导致关闭；单行上限 128 KiB。长字幕应只从 UTF-8 字符边界截取最新的一段供预览，完整最终转录由守护进程保管。默认底部居中，680 逻辑像素宽（受屏幕宽限制）、72 像素边距、17 像素字号、三行；支持 GTK 系统色、深色和浅色。自定义参数见 `voxtype-hybrid-overlay --help`。守护进程需负责隐私策略（上下文失效时立即发 `C`/关闭管道，不要在敏感上下文启动或刷新预览）。本进程从来不判断或改变输入焦点。
