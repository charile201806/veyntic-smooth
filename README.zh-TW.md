# Veyntic（v3.7.0）

**Veyntic** 是基於開源 Windows 懸浮工作列專案 **[Smooth](https://github.com/fursonek/smooth)** 核心深度改裝與擴充的輕量原生 Rust 桌面工具，完整遵循 **GNU GPLv3** 授權條款（詳見 [`LICENSE`](LICENSE) 與 [`NOTICE`](NOTICE)）。

將原本的 Smooth 懸浮多島工作列（剪貼簿、待辦事項、通知、行事曆、媒體控制與系統監控）完整承接下來，並在主面板新增「**工具**」分頁，原生整合 4 項高頻實用功能，同時針對日常使用痛點完成 2 項行為改裝。

---

## 核心特色

### 1. 主面板「工具」分頁 — 整合 4 大功能
在 Smooth 主面板分頁列（`剪貼簿 ｜ 待辦事項 ｜ 通知 ｜ 工具`）中，沿用原生毛玻璃圓角卡片與深淺色主題，按需啟停、待機零多餘背景執行緒與連接埠：

- **跨裝置快傳（Web Drop + LocalSend v2）**
  - **Web Drop**：本機純 Rust 生成 QR Code 點陣與 6 位數一次性隨機配對碼，手機掃碼免裝 App 雙向傳送**文字、照片／剪貼簿圖片、檔案**三合一；支援內嵌圖片縮圖預覽、文字一鍵複製，以及 `HEAD` 與 `Range: bytes=...`（`206 Partial Content`）斷點續傳。僅接受 RFC1918 私有區網連線、具備速率限制與防 Zip-Slip 路徑淨化。
  - **LocalSend v2 相容互傳**：支援 UDP Multicast `224.0.0.167:53317` 區網裝置發現與 HTTP/HTTPS 雙向互傳，與手機／電腦端 LocalSend 互通。
- **智慧省電（SmartPower）**
  - 嚴守三條紅線：**不切換 Windows 電源計畫、不修改螢幕亮度與更新率、所有修改採用 Write-Ahead Undo 先落盤再修改並於退出自動還原**。
  - 支援處理器 EPP 三段切換（節能／平衡／效能）與電池低負載自動微調。
  - **一鍵自動背景程序降權**：自動將非前景背景程序降權至 `BELOW_NORMAL_PRIORITY_CLASS`、回前景立即恢復；內建硬性保護名單（系統安全、輸入法、主要瀏覽器、即時通訊、編譯與影音重載工具，並透過 WASAPI `IAudioSessionManager2` 動態保護正在輸出音訊的程序），支援自訂保護名單。
- **即時字幕（Gemini Live Translate）**
  - 純 Rust WASAPI Loopback 系統音訊擷取，即時重取樣為 **16kHz、Mono、16-bit PCM** 搭配靜音門檻送出。
  - 連線 `models/gemini-4-live-translate` 雙向 WebSocket，支援多組握手變體自動適配、`sessionResumption` 續傳與 `goAway` 無縫重連。
  - 獨立極簡雙語懸浮字幕條（啟動立即顯示連線狀態與清楚中文錯誤提示；無焦點、置頂、預設滑鼠穿透，支援切換「調整位置」拖曳保存座標，收到翻譯後靜音逾 10 秒自動柔和淡出）。
- **音樂即時同步歌詞**
  - 雙軌按需啟停：相容既有瀏覽器擴充（`127.0.0.1:47391`）推送，或免外掛自動透過公開 **LRCLIB API** 查詢同步 LRC 歌詞，於底部媒體膠囊副標行（鎖高不變大）與主面板媒體卡即時同步顯示當句歌詞。
- **AI 額度監控（含 Antigravity）**
  - 支援在設定頁與懸浮工作列顯示及管理 Antigravity 額度視窗（本機 `%LOCALAPPDATA%\VeynticSmooth\antigravity-quota.json`，絕不探測未公開私有介面）。
- **雙向自動更新**
  - 停用上游 Smooth 原版更新檢查，改由 `veyntic-sys::updater` 統一管理，支援 `update.json` SHA-256 校驗、先執行 SmartPower 全還原再由 `<1 MB` 獨立守護程式 `veyntic-guard.exe` 原地替換重啟。
  - 同時相容既有 Veyntic v2 動態島軟體內 `channels.v3_rust` 一鍵升級與切回 `v2_stable` 救援路徑。

### 2. 原生外觀與互動體驗改裝
- **真正的液態玻璃（Liquid Glass）外觀**：`Backdrop::Live` 即時背景模糊搭配色彩鮮活度增強、清透低遮蔽底色、雙角度菲涅耳高光邊框（Specular Fresnel Rim）與頂部微折射光帶。
- **通知膠囊鎖定高度（只變長、不變高）**：`pill_lock_height_on_notify`（預設開啟），收到系統通知時膠囊嚴格維持與相鄰島嶼等高（`46px`），改以單行水平彈簧拉長（上限 `min(螢幕寬度 * 32%, 420px)`）。
- **可選隱藏 Windows 原生右下角通知橫幅**：採用非破壞性 Win32 `SetWinEventHook` 隱藏原生通知彈窗（絕不修改 `ToastEnabled` 登錄檔），讓通知完整保留於 Veyntic 底部膠囊。
- **工作列覆蓋視窗支援「特定軟體例外不覆蓋」**：平時維持原生覆蓋模式；透過零輪詢 `SetWinEventHook` 監聽，僅在命中例外名單且視窗於該螢幕最大化或實際邊界（`DWMWA_EXTENDED_FRAME_BOUNDS`）與工作列重疊時，對該螢幕執行退讓（預設平滑滑出底緣留 `3px` 感應帶，可切換退至視窗 Z-order 後方）。

---

## 安裝、試跑與升級

### 安全並排試跑（不影響現有桌面工作列）
下載並解壓 Release 壓縮包後，可先使用 `--try` 模式並排體驗：

```powershell
.\Veyntic.exe --try
```

若想使用獨立暫存設定目錄進行測試，可搭配環境變數 `SMOOTH_HOME`：

```powershell
$env:SMOOTH_HOME = "$env:TEMP\veyntic-smooth-try"
.\Veyntic.exe --try
```

### 首次啟動與既有使用者升級
- **獨立設定目錄 `%LOCALAPPDATA%\Veyntic\`**：首次啟動若尚無 `%LOCALAPPDATA%\Veyntic\` 且偵測到舊版 `%LOCALAPPDATA%\Smooth\`，自動一次性無痛複製遷移既有排版與待辦（不刪原檔）。
- **從未安裝過 Smooth（或由 Veyntic v2 動態島直接升級）**：本程式已完整內建執行引擎，首次啟動偵測到設定不存在時會自動建立繁體中文預設配置（零寫死個人姓名稱呼）。
- **獨立擴充設定目錄**：`%LOCALAPPDATA%\VeynticSmooth\`（含 `ext-settings.json`、DPAPI 加密之 `secrets.bin`、`antigravity-quota.json` 與 `smartpower-undo.json`）。

---

## 隱私與安全承諾

- **API Key 安全儲存**：Gemini API Key 僅透過 Windows DPAPI（`CryptProtectData` + `CRYPTPROTECT_UI_FORBIDDEN`）加密儲存於本機 `secrets.bin`，絕不寫入明文 JSON、日誌或錯誤訊息；輸入欄禁止複製且防螢幕閱讀器讀取明文。
- **零個人資訊外洩**：所有公開原始碼與建置產物皆須通過 `scripts/Check-Privacy.ps1` 強制掃描（攔截個人路徑、金鑰／Token 與本機設定檔）。

---

## 從原始碼建置

```powershell
# 執行零個資檢查
.\scripts\Check-Privacy.ps1

# 建置與執行測試
.\scripts\Build-SmoothV3.ps1 -Test

# 打包 Release 壓縮包與 SHA-256
.\scripts\Pack-V3Release.ps1 -Version 3.7.0
```

> 建置腳本預設將 `CARGO_TARGET_DIR` 導向純英文路徑以避免連結器因非 ASCII 路徑發生問題。

---

## 授權與歸屬

本專案基於 [fursonek/smooth](https://github.com/fursonek/smooth)（GNU GPLv3）修改而成，完整授權條文與修改摘要請見 [`LICENSE`](LICENSE) 與 [`NOTICE`](NOTICE)。
