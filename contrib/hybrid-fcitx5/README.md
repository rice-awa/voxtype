# Fcitx5 session bridge

这是 Fcitx5 模块，不是输入法引擎。启动它不需要把当前输入法切换为 Voxtype。安装后在独立测试会话重启 Fcitx5 或下次登录加载。编译示例：

```sh
cmake -S contrib/hybrid-fcitx5 -B build/hybrid-fcitx5 -DCMAKE_INSTALL_PREFIX=/usr
cmake --build build/hybrid-fcitx5
ctest --test-dir build/hybrid-fcitx5 --output-on-failure
```

- 本地 IPC 是 `$XDG_RUNTIME_DIR/voxtype-hybrid-fcitx5.sock`，要求目录仅当前用户可访问；套接字权限 0600，使用 `SO_PEERCRED` 检查 UID。其他同用户进程**不是**本协议的安全边界。
- 每个录音对应唯一随机会话 ID（16–64 个十六进制字符）。每次请求是一个连接，一行以 Tab 分隔、以 LF 结尾：`BEGIN id auto|fcitx5|overlay|none`、`PARTIAL id hex_utf8`、`CHECK id`、`COMMIT id hex_utf8`、`CANCEL id`。回答一行 `OK`、`NO_PREEDIT`、`UNSAFE`、`STALE` 或 `ERROR`。COMMIT 即使丢失响应也**不得重试**。
- BEGIN 将会话绑定到唯一已聚焦的 InputContext；失焦、销毁、重置、能力变化、输入法切换或用户按键都会让旧会话失效。请至少每 10 秒 CHECK；连续 30 秒无命令，模块自动清除自己的预编辑。断开单次命令连接不等于取消会话。
- 原生预编辑使用 Fcitx5 的 clientPreedit、UTF-8 字节光标和 DontCommit 标记。支持客户端自行在失焦时提交预编辑的输入框仅返回 `NO_PREEDIT`，避免客户端绕过取消逻辑。已有输入法候选/预编辑不被覆盖；若提交时仍在组合则拒绝写入。
- 对已标记密码、敏感、禁用输入法的字段和不支持可靠字段用途提示的旧 XIM/未知前端拒绝发票据；不读应用的已有文本或剪贴板。前端必须如实报告字段用途和焦点变化，不能保证识别应用自身未标记的秘密字段。没有可验证输入上下文时不能退回模拟按键、粘贴到当前窗口。
- `protocol` 测试验证 UTF-8 与报文；`focus` 使用真实 Fcitx Core 和模拟输入框验证光标、敏感字段、取消、焦点变化和单次提交；`socket` 测试真实插件套接字。只有独立套接字探针被策略禁止时才跳过 IPC 测试；设置 `REQUIRE_NATIVE_IPC=1` 可将它视作失败。以上不能代替 KDE/Wayland 实机测试。
