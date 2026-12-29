# Veyntic Smooth v3.6.0 發行說明

**發佈日期**：2026-12-29  
**起始版本**：`v3.6.0`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 核心重構）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## 主要亮點

### 1. 以 Smooth 原生 Rust 引擎為核心重構
- 徹底取代舊版 v3 原型，直接承接 Smooth 的極致輕量與原生毛玻璃質感。
- 實測待機表現：**CPU 0.43%**、**Private Memory 21.05 MB**，Release 壓縮包僅 **2.28 MB**。
- 完整沿用既有 `%LOCALAPPDATA%\Smooth\` 設定與待辦；首次啟動若無設定，自動初始化台灣繁體中文預設配置（無須額外下載任何元件，零寫死個人姓名）。

### 2. 主面板「工具」分頁整合 4 大功能
1. **跨裝置快傳**：Web Drop（純 Rust 本機 QR Code、6 位數一次性配對碼、RFC1918 私有區網限制、速率限制、`HEAD` + `Range` `206` 斷點續傳、防 Zip-Slip）＋ LocalSend v2 區網互傳。
2. **智慧省電（SmartPower）**：不切電源計畫、不改亮度與更新率；EPP 三段切換與低負載自動微調；一鍵自動背景程序降權（內建防誤傷保護名單＋WASAPI 動態保護發聲音訊程序）；Write-Ahead Undo 先落盤再修改、退出自動還原。
3. **即時字幕（Gemini Live Translate）**：純 Rust WASAPI Loopback 16kHz 單聲道 PCM 擷取、雙向 WebSocket 串流與獨立極簡雙語懸浮字幕條（無焦點、滑鼠穿透、支援拖曳調整位置、靜音自動淡出）。
4. **雙向自動更新**：SHA-256 校驗、先執行 SmartPower 全還原再交由 `<1 MB` `veyntic-guard.exe` 原地安全替換重啟；完整相容既有 v2 動態島 `channels.v3_rust` 一鍵升級與 `v2_stable` 回退。

### 3. Smooth 原生行為 2 項客製修改
- **通知膠囊鎖定高度**：通知彈出時膠囊高度嚴格鎖定為基準 `46px`，只水平拉長不增高。
- **工作列覆蓋例外不覆蓋**：支援依執行檔名設定例外名單（含一鍵從目前開啟視窗勾選加入），僅在該螢幕最大化或實際邊界重疊工作列時平滑退讓。

### 4. 安全與品質驗證
- **全 Workspace 單元測試**：531 passed / 0 failed / 4 ignored，零 Rust 編譯警告。
- **隱私檢查**：`scripts/Check-Privacy.ps1` 全數通過（零個人路徑、零金鑰、零本機設定檔）。
- **資安防護**：Gemini API Key 以 Windows DPAPI 加密儲存於 `secrets.bin`；已封堵 Zip-Slip 頂層路徑繞過漏洞。

---

## 發行檔案與校驗資訊

| 檔案名稱 | 大小 | SHA-256 |
| :--- | :--- | :--- |
| `Veyntic-win-v3.6.0-rust-x64.zip` | `2,393,986 bytes`（2.28 MB） | `1c9a37a904282ef42894220831b24340c6c9d0d7f859d696ca0c788dc45e8906` |

壓縮包內含：
- `Veyntic.exe`（4,746,240 bytes）
- `veyntic-guard.exe`（398,848 bytes）
- `LICENSE`（GNU GPLv3）
- `NOTICE`（上游 `fursonek/smooth` 歸屬與修改聲明）

> **注意**：可先使用 `.\Veyntic.exe --try` 安全並排試跑體驗，不會影響現有桌面工作列。
