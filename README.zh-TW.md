<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="96" alt="Solinear 標誌">

# Solinear

**給你自己裝置用的遊戲級遠端桌面。免費、開源，中間沒有我們的任何伺服器。**

[English](README.md) · **繁體中文** · [solinear.stream](https://www.solinear.stream/zh/)

**[下載最新版本](../../releases/latest)**（Windows、Mac、Android、[iOS](https://github.com/WindyCityJess/iOS-Solinear)）

<img src="docs/images/devices.png" width="760" alt="Solinear 的裝置清單：每張電腦卡片顯示那台電腦自己的桌布，旁邊有播放按鈕、連線方式和延遲">

</div>

---

### 在用向日葵、DeskIn 或 TeamViewer？

不能拿來打遊戲？畫質和幀率要付費才解鎖？每次連線都要經過別人的伺服器？

### 試過開源的組合：Moonlight、Sunshine 和 Tailscale？

它們很棒：遊戲串流等級的延遲、完整幀率、你自己的私人網路。但那是三套程式要分別安裝和設定：連接埠、配對 PIN 碼、設定檔，還有每台電腦上的權限。

### 試試 Solinear。

Solinear 把 **Moonlight**、**Sunshine/Apollo** 和 **Tailscale** 整合成一個 App。安裝、登入一次，你帳號下的每一台電腦就會出現在清單上，旁邊有個**播放**按鈕。不用設定連接埠轉送、不用 PIN 碼、不用改設定檔，也不用訂閱。

---

## 功能

- **遊戲串流等級的畫質。** 硬體編碼與解碼、高幀率（上限為主機螢幕的更新率，例如 MacBook Pro 的 120 Hz）、低延遲。這和大家拿來把電腦遊戲串流到電視上的是同一套技術。
- **一鍵連線。** 你的裝置透過你的 Tailscale 帳號找到彼此。配對自動完成，而且只有登入*你*帳號的裝置能連線。
- **在哪都能用。** 在家、在公司、用行動網路都行。只要可能，連線都是裝置對裝置直連。
- **我們沒有任何伺服器。** 沒有中繼、沒有帳號資料庫、沒有使用數據回傳。唯一用到的外部服務是 Tailscale 的協調服務，用的是你自己的帳號。
- **一眼看清你的電腦。** 每張裝置卡片會顯示那台電腦自己的桌布（只有你看得到）、連線方式和延遲。有淺色和深色主題，也可以跟著系統切換。
- **串流中的工具列**：全螢幕、遊戲模式（為 3D 遊戲鎖定滑鼠）、切換主機的螢幕、畫質和解析度，以及主機的鎖定／重新啟動／關機／工作管理員。

  <img src="docs/images/toolbar.png" width="244" alt="串流中的工具列：螢幕 1/2、全螢幕、遊戲模式、更多">

- **Mac 和 Windows 雙向都行。** 用 PC 串流 Mac，或用 Mac 串流 PC 都可以。快捷鍵會自動對應，所以在 Mac 上串流 Windows 電腦時，按 Cmd+C 就是複製。
- **Android 用戶端**：環形滑鼠、專屬鍵盤列，還有**可以自訂的遊戲手把**：移動和縮放按鍵、新增任何鍵盤按鍵或滑鼠按鍵、按住或切換模式、8 方向搖桿或滑鼠搖桿，以及遊戲模式下用手指轉動視角。還可以把電腦釘選到主畫面或快速設定，一鍵連線、喚醒、鎖定或讓它睡眠。
- **剪貼簿同步與傳送檔案**，在你的裝置之間互傳。
- **邀請朋友。** 讓別人以訪客身分串流你的電腦：**這台電腦 → 訪客 → 邀請朋友**會複製一則訊息，裡面有你的 Tailscale 共用連結和這台電腦的 9 位數配對碼。對方把訊息貼到**裝置 → 用配對碼連線**（電腦版或 Android），接受共用後，由你按「允許」（或把密碼告訴對方）。訪客能做什麼、能用多久都由你決定。
- **從任何地方喚醒睡眠中的電腦**：搭配選用的 [Solinear Waker](#solinear-waker選用)，一支放在家裡網路上的小型 ESP32 棒，你按下**喚醒**時它就送出網路喚醒（Wake-on-LAN）訊號。
- **AI 控制（需自行開啟）。** 內建的 MCP 伺服器讓 Claude 這類 AI 助理能查看並操作你自己的電腦。預設關閉，要每台電腦個別開啟，執行指令另有獨立開關。
- **自己照顧自己。** 更新會自動安裝（有簽章，而且不會在串流中途更新），設定裡也有**檢查更新**；主機的串流伺服器如果停了，會自己重新啟動。
- **和你現有的軟體和平共處。** Solinear 使用自己的連接埠和自己的網路節點，不會和你已經在用的 Tailscale、Moonlight、Sunshine 或 Apollo 衝突。

<p align="center">
  <img src="docs/images/this-pc.png" width="49%" alt="這台電腦：讓我的其他裝置串流這台電腦、這台電腦的配對碼和訪客">
  <img src="docs/images/settings.png" width="49%" alt="設定：主題、語言和說明">
</p>

## 運作方式

```mermaid
flowchart LR
    subgraph You["你用來看串流的裝置"]
        A["Solinear App<br/>+ Moonlight（修改版）"]
    end
    subgraph Host["被串流的 PC 或 Mac"]
        B["Solinear App<br/>+ Apollo / Sunshine"]
    end
    A <-- "你的私人 Tailscale 網路<br/>（盡可能直連）" --> B
    W["Solinear Waker<br/>（選用，ESP32）"] -. "網路喚醒" .-> B
    A -. "喚醒請求" .-> W
```

1. **網路。** 一個小型輔助程式內建 Tailscale 節點（`tsnet`），你的裝置不用設定連接埠轉送，就能在你的私人 tailnet 上找到彼此。
2. **主機。** 在被串流的電腦上，Solinear 會自動設定並執行串流伺服器：Windows 上是修改過的 [Apollo](https://github.com/ClassicOldSong/Apollo)，Mac 上是 [Sunshine](https://github.com/LizardByte/Sunshine)。Windows 上它以 SYSTEM 服務執行，所以登入畫面和系統管理員提示也能串流。
3. **用戶端。** 在你用來看的裝置上，由修改過的 [Moonlight](https://github.com/moonlight-stream/moonlight-qt) 播放串流，上面再加上 Solinear 的工具列。
4. **配對。** 每台主機上有個小型 Solinear 代理程式，透過 tailnet 完成配對，而且只接受同一個帳號的裝置。

## 安裝

> Solinear 還在早期階段。安裝檔還沒有程式碼簽章，所以第一次開啟時 Windows SmartScreen 和 macOS Gatekeeper 會跳出警告。

### Windows

1. 從[最新版本](../../releases/latest)下載 `Solinear-windows.msi` 並執行。如果 SmartScreen 跳出警告，點**其他資訊 → 仍要執行**。之後的版本會從 [windows-build 發行版](../../releases/tag/windows-build)自動更新（有簽章，不會在串流中途更新），也可以按**設定 → 檢查更新**。
2. 開啟 Solinear，點 **Sign in with Tailscale** 登入。
3. 在你想被串流的電腦上，打開 **This PC**，開啟 **Let my other devices stream this PC**。
4. 在你用來看的裝置上，點那台電腦旁邊的 **Play**。

### Mac

1. 從[最新版本](../../releases/latest)下載 `Solinear-mac.zip`，解壓縮後把 Solinear 拖進「應用程式」。它會從 [mac-build 發行版](../../releases/tag/mac-build)自動更新。
2. 如果要串流**這台** Mac，再安裝 Sunshine：`brew install lizardbyte/homebrew/sunshine`。
3. 開啟 Solinear 並登入，macOS 詢問時允許**螢幕錄製**和**輔助使用**。更新後如果 macOS 忘了這些權限，Solinear 會自己重新詢問。

### Android

從[最新版本](../../releases/latest)下載 `Solinear.apk` 並安裝，之後它會從 [android-build 發行版](../../releases/tag/android-build)自動更新。想搶先試用新功能，可以在設定裡開啟**測試版更新**（Windows 和 Mac 也有）。Android 只當用戶端：它可以串流你的 PC 和 Mac，但不能被串流。

### iPhone 和 iPad（社群專案）

[Solinear for iOS](https://github.com/WindyCityJess/iOS-Solinear) 是 [Jess Anderson](https://github.com/WindyCityJess) 以 Solinear 為基礎製作的獨立專案，可以在 iPhone 或 iPad（iOS 17 以上）上串流你的 PC 和 Mac。它不在 App Store 上，要自己簽署並安裝；使用免費的 Apple ID 時，每 7 天要重新簽署一次。步驟請見該專案的 README（英文）。這個 App 不是由我們建置或測試的，有問題請到[該專案](https://github.com/WindyCityJess/iOS-Solinear/issues)回報。

### Solinear Waker（選用）

一支一直開著的 [ESP32-S3](waker/)（在 LilyGO T-Dongle-S3 上製作與測試），它會加入你的 tailnet，並喚醒它所在網路上睡眠中的電腦，讓你從任何地方都能按**喚醒**。它的螢幕會顯示每個步驟（誰發出請求、哪台電腦、送出了幾個封包）。

要被喚醒的電腦需要用有線網路連線，在 BIOS 和網路卡設定中開啟網路喚醒（Wake-on-LAN），如果要從關機狀態喚醒，還要關閉「快速啟動」。製作和燒錄方式請見 [`waker/`](waker/)（英文）。

## 連接 AI

你其中一台電腦上的 AI 應用程式，可以查看並使用你的**其他**電腦。兩台都要安裝 Solinear，並登入同一個帳號。

1. 在要讓 AI 使用的電腦上：**這台電腦 → AI 控制 → 讓 AI 助理使用這台電腦**。執行指令是另一個開關；開啟**先問我的手機**後，要等你允許才會執行。
2. 在執行 AI 的電腦上：**這台電腦 → 連接 AI**。Claude Code 按**加入**；其他應用程式按**複製設定**，貼到它的 MCP 設定中。
3. 開啟新的 AI 工作階段，例如說「擷取我辦公室電腦的畫面」。請保持 Solinear 開啟。

在 Windows 上手動加入 Claude Code（Mac 的路徑是 `/Applications/Solinear.app/Contents/MacOS/solinear`）：

```powershell
claude mcp add --scope user solinear -- "C:\Program Files\Solinear\solinear.exe" mcp
```

## 從原始碼建置

| 部分 | 位置 | 說明 |
|---|---|---|
| 桌面 App（Windows、Mac） | [`app/`](app/) | Tauri 2（Rust）加上純 HTML/JS。Windows 上：先執行 `app\stage-windows.ps1`，再到 `app/src-tauri` 執行 `npx @tauri-apps/cli@2 build`。 |
| 網路輔助程式 | [`app/helper/`](app/helper/) | Go，內建 Tailscale 的 `tsnet`。也會用 `gomobile` 編成 Android 函式庫。 |
| 串流伺服器（Windows） | [`apollo-patches/`](apollo-patches/) | 基於 Apollo 0.4.6 的修改，附建置步驟。 |
| 播放器 | [`moonlight-patches/`](moonlight-patches/) | 基於 moonlight-qt 的修改。 |
| Android | [`android-patches/`](android-patches/) | 基於 moonlight-android 的修改，加上 `release.ps1`。 |
| Waker | [`waker/`](waker/) | ESP-IDF 5.3 韌體，使用 [MicroLink](https://github.com/CamM2325/microlink)（非官方的 ESP32 Tailscale 用戶端）。 |

設計說明在 [app/CONTRACT.md](app/CONTRACT.md)（英文）。

## 隱私

- Solinear **沒有任何伺服器**。你的裝置和連線資訊都不會傳給我們。
- 你的裝置透過你自己的 Tailscale tailnet 連線。Tailscale 的協調服務會知道你有哪些裝置（任何 Tailscale 設定都一樣）；串流本身由 WireGuard 端對端加密，並盡可能在裝置之間直連。
- 主機只會和登入同一個帳號的裝置配對，或是和你邀請的訪客配對（需要你的共用連結、這台電腦的配對碼，以及你按「允許」或提供密碼）。

## 目前狀態

還在早期，而且更新很快。它每天都在 Windows、macOS 和 Android 之間實際使用，但難免有些小問題。歡迎回報問題和提交 Pull Request，請見 [CONTRIBUTING.md](CONTRIBUTING.md)（英文）。

## 貢獻者

- [Jess Anderson](https://github.com/WindyCityJess)：[Solinear for iOS](https://github.com/WindyCityJess/iOS-Solinear)（iPhone 和 iPad 用戶端）

## 授權

Solinear 是以 **GNU 通用公共授權條款第 3 版（GPL-3.0）** 發布的自由軟體，詳見 [LICENSE](LICENSE)。

它建立在以下專案之上，並包含它們的修改版：

| 專案 | 授權 |
|---|---|
| [Moonlight](https://github.com/moonlight-stream)（moonlight-qt、moonlight-android） | GPL-3.0 |
| [Apollo](https://github.com/ClassicOldSong/Apollo) / [Sunshine](https://github.com/LizardByte/Sunshine) | GPL-3.0 |
| [Tailscale](https://github.com/tailscale/tailscale)（`tsnet`） | BSD-3-Clause |
| [MicroLink](https://github.com/CamM2325/microlink)（Waker 韌體） | MIT |
| [Potato Workspace](https://github.com/Potato-dev-inc)（Potato-dev-inc，`app/src-tauri/src/acp/` 的 ACP 用戶端程式碼） | MIT |

我們對它們的修改放在 [`moonlight-patches/`](moonlight-patches/)、[`apollo-patches/`](apollo-patches/) 和 [`android-patches/`](android-patches/)。

Solinear 與 Moonlight、Sunshine、Apollo、Tailscale，以及上面提到的任何商業產品皆無關聯。所有商標均屬其各自擁有者。
