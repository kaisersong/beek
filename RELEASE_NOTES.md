## BeeK v1.1.8

- macOS 翻译卡片的顶部拖动条更小，底部显示 BeeK。点右下角的图钉，切回其他应用时卡片仍保留。再点一次即可取消钉住。
- 在 macOS 卡片内拖选译文，按 ⌘C 或点复制按钮即可复制选中部分。未选中时，复制按钮会复制整条结果。
- 在访达、Dock 或 Windows 文件资源管理器中选择文件和图标时，BeeK 会忽略这些选区。编辑文件名时仍可划选文字翻译。
- Windows 安装包和便携版新增命令行入口 `beekctl.cmd`。`start` 启动已登录桌面上的 BeeK，`status` 查询状态，两者均输出 JSON。重复启动会返回已有进程的 PID。

macOS 下载经过 Developer ID 签名和 Apple 公证。Windows x64、ARM64 各提供未签名预览版安装包和便携 ZIP。各版本下载均提供 SHA256 校验值。

### English

- On macOS, the translation card has a smaller drag handle and a BeeK footer. Click the pin in the lower-right corner to keep the card visible while using another app. Click again to unpin.
- Select a passage in a macOS card and press ⌘C or click Copy. With no selection, Copy takes the whole result.
- BeeK ignores file and icon selections in Finder, the Dock and Windows File Explorer. Text selected while editing a filename can still be translated.
- Windows installers and portable packages now include `beekctl.cmd`. Use `start` to launch BeeK on the logged-in desktop and `status` to query it. Both return JSON. Starting BeeK again returns the existing PID.

The macOS downloads are Developer ID signed and Apple notarized. Windows x64 and ARM64 each have an unsigned preview installer and portable ZIP. SHA256 checksums accompany the downloads.
