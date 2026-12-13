# <img src="resources/icons/BeeK-app-256.png" width="40" height="40" alt="BeeK icon"> BeeK

Select text. Click the bee. Understand more.

A lightweight desktop translator. Translate text where you select it, or capture a screen region when the text isn't selectable. Available for macOS (Apple silicon) and Windows 11 (x64 and ARM64 preview).

Built with **Rust + GPUI**. Rust handles text selection, translation and background work; GPUI renders the bee button and translation cards, with native platform APIs providing system integration.

Thanks to the Zed team for including BeeK in [Awesome GPUI](https://zed-industries.github.io/awesome-gpui/)! See [PR #498](https://github.com/zed-industries/awesome-gpui/pull/498).

[简体中文](README.md)

[![Latest release](https://img.shields.io/github/v/release/kaisersong/beek)](https://github.com/kaisersong/beek/releases/latest)

**[Download for macOS (Apple silicon)](https://github.com/kaisersong/beek/releases/latest/download/BeeK.dmg)** · **[Windows x64 installer](https://github.com/kaisersong/beek/releases/latest/download/BeeK-windows-x64-setup.exe)** · **[Windows ARM64 installer](https://github.com/kaisersong/beek/releases/latest/download/BeeK-windows-arm64-setup.exe)** · [All releases](https://github.com/kaisersong/beek/releases)

Quick links: [Install](#install) · [Screenshot translation](#screenshot-translation) · [Permissions](#permissions-macos) · [FAQ](#faq)

<p align="center">
  <img src="resources/screenshots/onboarding-welcome-en.png" width="960" alt="BeeK macOS welcome screen, with a translation card preview and a Get started button.">
</p>

**New in 1.1.9.** Screenshot translation is available on macOS and Windows. Drag over text in an image, scan, or subtitle and release to recognize and translate it. [Release notes](RELEASE_NOTES.md)

| Feature | macOS | Windows 11 (x64 and ARM64) |
| --- | --- | --- |
| Select text → click the bee → translate | Available | Available |
| Select a screen region → OCR → translate | Available | Available |
| Doubao translation and word explanations | Available | Available |
| Onboarding, bilingual UI, eight target languages | Available | Available |
| Multiple providers and configurable result cache | Available | Available |
| Distribution | Developer ID signed and notarized | Unsigned public preview |

## Translation cards and copying

An unclicked bee button hides after five seconds. A new selection starts a fresh timer, and hiding the button preserves any existing translation card.

On macOS, drag to select a passage in the card, then press ⌘C or click the copy button. With no text selected, the button copies the whole result, including the headword and available pronunciation for dictionary entries. You can copy text as it streams in. Loading, errors and blank results leave the clipboard untouched.

Dictionary results move a complete pronunciation line into the header. The speaker button reads the original word. Other translations keep their first line.

Drag the handle at the top to move the card. Click the pin at the bottom right to keep it visible while working in another app. Click the pin again to restore click-outside dismissal. Each new translation starts unpinned.

## Screenshot translation

Choose Screenshot Translation from the menu bar or tray. The menu item shows your current shortcut, which defaults to `⌥⌘X` on macOS and `Ctrl+Alt+X` on Windows. Drag over text in an image, scan, or subtitle and release to recognize and translate it automatically. The image stays on your device. Your current translation service receives the recognized text.

The card shows the original above the translation. Click the pencil to correct the recognized text, or drag the top handle to move the card. The card stays in the visible screen area as its contents grow. On macOS, grant screen recording permission and use Screenshot Shortcut in the menu to change the keys. On Windows, recognition depends on the system OCR language packs, and you can change the keys in BeeK settings. Clearing the shortcut leaves the menu action available.

## Install

### macOS (Apple silicon, 3 steps)

1. **Download** **[BeeK.dmg](https://github.com/kaisersong/beek/releases/latest/download/BeeK.dmg)** (stable file name, always the latest release), or pick a specific `BeeK-v<version>.dmg` from [Releases](https://github.com/kaisersong/beek/releases).
2. **Install:** open the dmg and drag `BeeK` onto the `Applications` shortcut, then eject the disk image.
3. **Open:** double-click BeeK. Official releases are **Developer ID signed and Apple notarized**, so Gatekeeper lets them through — **no right-click → Open and no Terminal commands are needed**. First launch opens a four-step guide that ends with enabling Accessibility and a trial translation (see [Permissions](#permissions-macos)).

To verify the default download, run `shasum -a 256 BeeK.dmg` and compare it with the `BeeK.dmg` entry in [`SHA256SUMS.txt`](https://github.com/kaisersong/beek/releases/latest/download/SHA256SUMS.txt) from that same release. For a versioned DMG, download its matching `.sha256` file and run `shasum -a 256 -c BeeK-v<version>.dmg.sha256`, replacing `<version>` with the release version. The versioned ZIP is for the built-in updater.

To launch the installed app from Terminal, run `open -a BeeK`.

If macOS blocks the app, see the [FAQ](#faq).

### Windows 11 (3 steps)

1. **Download** the packages for your system type under Settings → System → About. x64: [Installer](https://github.com/kaisersong/beek/releases/latest/download/BeeK-windows-x64-setup.exe) / [Portable ZIP](https://github.com/kaisersong/beek/releases/latest/download/BeeK-windows-x64.zip). ARM64: [Installer](https://github.com/kaisersong/beek/releases/latest/download/BeeK-windows-arm64-setup.exe) / [Portable ZIP](https://github.com/kaisersong/beek/releases/latest/download/BeeK-windows-arm64.zip). Windows builds are unsigned public previews; verify the published SHA256 first if you like.
2. **Install:** run the installer, or extract the **whole** ZIP and keep `beek.exe` together with its matching `beek-selection-host.exe` — the pair is verified at startup, so never mix files from different builds.
3. **First run:** SmartScreen / unknown-publisher prompts may appear — click **More info → Run anyway**. Then open BeeK from the Start menu.

In PowerShell, switch to the installation's `bin` directory or the folder containing the portable `beek.exe`. Run `.\beekctl.cmd start` to launch BeeK or `.\beekctl.cmd status` to check its status. Both commands return JSON. Repeated starts return the existing PID. A service shell running as the logged-in user can launch BeeK on that user's desktop. Use `-SessionId` to choose between multiple desktops.

Windows reads selections through system UI Automation and needs no macOS-style permission grants. Full mixed-DPI/multiple-monitor acceptance is still pending. See the [Windows usage guide](packaging/windows/README-WINDOWS.txt).

## Permissions (macOS)

**Selection translation** needs Accessibility but does not capture the screen. **Screenshot translation** additionally needs Screen Recording; you can decline it and still translate selected text. Browser Automation is optional. These macOS permissions do not apply on Windows.

| Permission | Required? | Purpose |
| --- | --- | --- |
| Accessibility | For selection translation | Read selected text in other apps and show the bee next to the selection |
| Screen Recording | For screenshot translation only | Capture the selected screen region for on-device text recognition |
| Automation (control browsers) | Optional | Ask Safari / Chrome directly for the selection without touching the clipboard; without it, BeeK falls back to the app's own Copy command / clipboard |

### 1. Accessibility (required)

1. Click the menu-bar bee → **Enable selection permission (Accessibility)…** to open the system panel directly. Equivalent command:

   ```bash
   open "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
   ```

2. In **System Settings → Privacy & Security → Accessibility**: turn on BeeK if it is listed; otherwise click **+** and add `/Applications/BeeK.app`, then turn it on.
3. **No need to quit BeeK** — the grant takes effect automatically within about two seconds. If nothing happens, use **Restart BeeK** in the menu.

**Checked but still not working?** The list probably holds an entry for an old signing identity: remove the old BeeK entry with **−**, add it again, switch it on, then choose **Restart BeeK**. macOS ties Accessibility grants to the **signing identity**: updates between official releases (including the built-in updater) keep the grant; switching between local builds and official releases, or ad-hoc re-signing, requires granting once more.

**Verify:** select text in Notes — the bee should appear next to the selection; click it to translate. You can also reopen **Getting started…**; its last step includes a trial translation.

### 2. Automation (optional, browser selection)

In Safari / Chrome and other browsers, BeeK can read the selection via AppleScript without using the clipboard.

1. Open the browser you want to authorize (the picker only lists running browsers).
2. Click **Enable automation permission (control browser)…** in the BeeK menu, choose the browser, then click **Allow** in the system prompt.
3. Chromium browsers (Chrome / Edge / Brave / Arc) also need **View → Developer → Allow JavaScript from Apple Events**; without it BeeK falls back to the app's own Copy command.

**Previously clicked "Don't Allow"?** macOS will not ask a second time, and the Automation list **cannot be populated manually with +**. Click the menu item again: BeeK reports the denial and offers to open System Settings, where you can enable the browser under **Privacy & Security → Automation → BeeK**. Equivalent command:

```bash
open "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"
```

Without this grant BeeK still works through the app's own Copy menu item and the clipboard fallback (the clipboard is restored immediately after reading).

## Start translating on macOS

The four-step onboarding covers welcome, selection gestures, service setup, and permissions with a trial translation. You can reopen it from **Getting started…** in the BeeK menu.

1. Enable BeeK under **System Settings → Privacy & Security → Accessibility**.
2. Choose a translation service. New macOS users can start with the shared Baidu service without a key.
3. Click **Try translation** to test the public sample. You do not need to select the sample text.
4. Select text in another app, then click the floating bee. A selection alone does not send a translation request.

**Doubao is recommended** for streaming translation and dictionary explanations. Create an API key in the [Volcengine Ark console](https://console.volcengine.com/ark/), enable your model, and enter the key and optional model/endpoint ID through onboarding or **Doubao API key…**. Calls use your own Ark account quota. Existing configurations keep their selected service and credentials.

For browser selection, BeeK can request Automation permission from its menu: open the browser first, then choose **Enable automation permission (control browser)…** and click Allow in the system prompt. If you previously denied it, macOS will not ask again — BeeK then offers to open **System Settings → Privacy & Security → Automation**, where you can enable the browser manually. Other selection fallbacks remain available. Full steps are in [Permissions](#permissions-macos).

Most macOS apps use Accessibility text selection without touching the clipboard. CloudHub can report shifted text through that API, so BeeK reads its own Copy command instead and restores all clipboard types, including images. This workaround currently applies to CloudHub; it does not assume that every Electron app has the same issue.

## Translation services on macOS

Open **Translation service: …** to switch between shared Baidu, your own Baidu key, Doubao / OpenAI-compatible APIs, Azure Translator, Google Cloud Translation, MyMemory, or LibreTranslate / Argos. Each service keeps its own settings.

The shared Baidu service requires no key in the app, has limited shared quota, and accepts up to 1,500 UTF-8 bytes per request. Text is forwarded through the BeeK gateway to Baidu. Other hosted services use your own credentials and account quota. Dictionary explanations are provided by Doubao / OpenAI-compatible models; the other services return plain translations.

## Two independent language settings

- **App language:** system default, Simplified Chinese, or English. This changes the interface.
- **Translate to:** Simplified Chinese, English, Japanese, Korean, Traditional Chinese, French, German, or Spanish. This changes the translation request; the default is Simplified Chinese.

Both pickers are in the menu-bar menu and onboarding. Local services depend on installed language models; MyMemory requires an explicit source language.

## Result cache on macOS

All connected engines use a bounded, process-local cache. Successful complete results can be displayed immediately without another model or service request. Different providers, accounts, request settings, and target languages have separate cache identities.

Open **Translation cache…** to change the limits. Defaults are **128 entries / 30 minutes**; maximums are **1,000 entries / 24 hours / 2 MiB total**. Set either entry count or lifetime to zero to disable it. Cached results are cleared when BeeK exits.

## Local translation

LibreTranslate provides the API and Argos provides local models. BeeK includes an offline guide and a copyable AI setup prompt under **Translation service: … → LibreTranslate / Argos → Local installation guide…**. Copying instructions does not execute commands or install models.

- [Installation guide](resources/help/libretranslate-install.en.txt)
- [AI setup prompt](resources/help/libretranslate-agent-prompt.en.txt)

Use a loopback endpoint such as `http://127.0.0.1:5000/translate`. Install and verify the required source/target model pair with a public sample before enabling the service in BeeK.

## Updates

On macOS, **Check for updates…** immediately shows progress in a modeless window. Downloading and installing are separate choices, menus remain usable, and update notices preserve your Dock setting. Automatic checks can prepare updates in the background for installation on exit.

Windows can optionally check for updates automatically. Installation remains manual; download a newer package from [Releases](https://github.com/kaisersong/beek/releases).

See the [Chinese README](README.md) for source builds, configuration examples, selection internals, and development tools. Internal engineering documents are maintained in the separate mydocs repository; they are not required to build BeeK.

## FAQ

Installation and permission questions are collected here; for anything else, open an [issue](https://github.com/kaisersong/beek/issues) with the app name and your OS version.

**1. Do I need an API key?**
No. The default shared Baidu service works without a key (limited shared quota, up to 1,500 bytes per request). For streaming translation and dictionary explanations, bring your own Doubao / OpenAI-compatible key, or run LibreTranslate locally for fully on-device translation.

**2. macOS says the app "can't be opened", is from an "unidentified developer", or "is damaged"?**
Official releases are signed and notarized and open with a double-click — no right-click → Open or Terminal commands needed. If blocked, confirm you downloaded from this repository's [Releases](https://github.com/kaisersong/beek/releases) and that the file is complete (verify the `.sha256`; "damaged" usually means an incomplete download). Only local builds or third-party repackages need right-click → Open. Do not re-sign official packages: that changes the signing identity and invalidates both the Accessibility grant and notarization.

**3. Accessibility is enabled but selection still does nothing?**
Check in order: ① BeeK is running (bee icon in the menu bar); ② remove the old BeeK entry from the Accessibility list with −, re-add `/Applications/BeeK.app` and switch it on; ③ choose **Restart BeeK** in the menu; ④ try Notes or Chrome to rule out app-specific selection issues. Switching between local builds and official releases always requires granting once more. See [Permissions](#permissions-macos).

**4. No bee in my browser?**
Safari: make sure Automation is granted (menu item **Enable automation permission (control browser)…**). Chrome / Edge / Brave / Arc: also enable **View → Developer → Allow JavaScript from Apple Events**. Without either, BeeK falls back to the app's own Copy command / clipboard.

**5. The bee disappears after a few seconds?**
Expected: an unclicked button hides after five seconds; a new selection brings it back. Open translation cards are not affected.

**6. Windows shows an unknown publisher / SmartScreen prompt?**
Windows builds are unsigned public previews: click **More info → Run anyway**, and verify the release SHA256 if you like. Extract the portable ZIP completely and keep `beek.exe` with its matching `beek-selection-host.exe`. No macOS-style permission grants are needed on Windows.

**7. What does BeeK send for translation?**
- **Selection translation:** Selecting text does not submit a translation request. Clicking the bee sends the selected text to your chosen service.
- **Screenshot translation:** When you release the selection, BeeK recognizes the text on-device and automatically sends that text, not the screenshot, to your chosen service. Editing the source and translating again sends the corrected text.

The shared Baidu service receives text through the BeeK gateway. Hosted services such as Doubao, Azure and Google use your own account. If you configure a translation service running on your device, the translation request can stay local too. The result cache is kept in memory and cleared when BeeK exits.

**8. Will an update reset my permissions?**
Updates between official releases (including the built-in updater) keep the Developer ID signing identity, so the Accessibility grant survives. Only switching between local builds and official packages, or re-signing, requires granting again.

## Windows preview

The Windows preview includes the same four-step onboarding composition as macOS,
using its horizon artwork, native interactive controls, service configuration and
explicit trial translation, plus Chinese/English/system UI language,
eight target languages, all seven translation providers and a configurable
memory cache. New users can start with free public Baidu translation; existing
Ark settings and credentials are preserved. Each service stores its own key in
Windows Credential Manager. Save settings with Ctrl+S; Try translation sends
only a public sample. Automatic update checks are optional; installation remains
manual. Updating preserves existing service settings and credentials.
