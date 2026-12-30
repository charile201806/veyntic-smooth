# Veyntic v3.8.1 發行說明

**版本**：`v3.8.1`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.8.1 跨裝置快傳（電腦 → 手機）全面升級

1. **修復電腦透過 LocalSend 傳送檔案／文字給手機失敗**
   - 官方 iOS／Android LocalSend 採用未帶 Server Authentication EKU 的自簽憑證，先前 WinHTTP 漏加 `SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE` 導致 Schannel 拒絕連線（Error `12179`）。
   - 現已補齊完整自簽憑證旗標、明確啟用 TLS 1.2／1.3、將等待手機按接受的逾時拉長至 90 秒，並於錯誤提示顯示具體 WinHTTP／HTTP 狀態碼。
2. **全新「先選內容、再選裝置」直覺兩步驟快傳流程**
   - 點擊 **`[傳檔案]`**、**`[傳照片]`**、**`[傳文字]`**（輸入後按 Enter／就緒）或 **`[貼上剪貼簿]`** 後，項目會自動暫存至卡片內的 **「待傳送」預覽列**（同時加入手機掃碼 Web Drop 清單），並自動展開下方線上 LocalSend 裝置清單。
   - 接著直接點擊目標手機／電腦旁的 **`[傳送]`** 按鈕，就能立刻把選好的檔案、照片、截圖或文字直傳至該裝置（也可連續傳給多台裝置，用完點「清除」即可）。

## 完整包含 v3.8.0 穩定大修版所有修復

- 全專案 P0／P1／P2 25 項深度稽核 Bug 全面清零。

### 1. 致命死鎖與 UI 凍結全面根治（P0）
- **跨裝置快傳無鎖傳送**：LocalSend 傳檔／傳文字改於釋放 `TransferManager` 外層鎖後在背景透過 `Arc<LocalSendService>` 串流傳輸，徹底消除傳檔時工作列凍結。
- **即時字幕死鎖根治**：解除 `reset_overlay_position()` 自我死鎖與拖曳字幕 AB-BA 死鎖；修復視窗建立前 `set_edit_mode(true)` 失效問題。
- **原生通知隱藏安全復原與無死鎖退出**：記錄曾隱藏的 Windows 11 通知視窗座標，關閉開關或退出時自動解除 `DWMWA_CLOAK` 並歸位；透過 `PeekMessageW` + `Condvar` 根治 `stop()` 競態死鎖；精準辨識 `ShellHost.exe` 橫幅並排除所有系統面板防誤殺。
- **非同步系統選檔對話框**：變更資料夾／傳檔案／傳照片改於背景執行緒開啟 `IFileOpenDialog`（並先收起置頂面板），不再卡住主執行緒或被面板遮擋。
- **緊急工作列還原與設定檔原子寫入**：`veyntic-guard` 完整支援列舉所有螢幕原生工作列並解除 `DWMWA_CLOAK`、`LWA_ALPHA` 與 `ABS_AUTOHIDE`；`atomic_write_bytes` 改用 `ReplaceFileW` 與 `.bak` 還原機制，防毒短暫鎖檔絕不遺失設定或金鑰。

### 2. 核心功能與效能升級（P1）
- **Antigravity AI 額度正式接線**：開啟開關或點擊 0%～90% 快速校準後，立即同步至 AI 額度島嶼與明細面板。
- **待機零無謂重繪**：`poll_ext()` 僅在狀態實際變動時才重繪介面，徹底消除開啟歌詞或快傳後每秒全工作列空轉耗電。
- **跨裝置快傳全面強化**：
  - LocalSend：支援 `/prepare-upload` 與 `/register` 的 `chunked`、`parse_simple_query` URL 解碼、防空 `descriptors` panic、收檔中斷自動刪殘檔回 `400`、防並發 TOCTOU、64KB 串流上傳（大檔不再整檔載入記憶體）、UDP 廣播回報不阻塞 `stop()`。
  - Web Drop：手機網頁改採指紋比對僅在清單變更時更新 DOM、圖片加上 `Cache-Control` 與 `Arc<Vec<u8>>` 避免每 3 秒重抓全部原圖；`/favicon.ico` 不計入 429 速率限制；中文下載檔名 RFC 5987 編碼；一鍵複製失敗自動降級提示；支援 chunked 上傳與斷線驗完整性。
  - 剪貼簿圖片：取得 DIB 後立刻釋放 `OpenClipboard` 再於鎖外轉 PNG，修復 `BI_BITFIELDS` 紅藍反色與下溢 panic。
- **即時字幕與歌詞**：修復 30 秒靜音斷線、`stop()` 立即取消接收不再卡 30 秒、拖曳座標同步回記憶體、運行中切換語言即生效、多組 `key=` 完整遮罩不外洩、歌詞橋接依 `Content-Length` 讀完完整 Body 並於 `stop()` 清空 `in_flight_key`。
- **智慧省電／更新守護／安裝統一**：手動切換 EPP 不再被自動省電 1 秒覆蓋、關閉自動省電絕不短路漏還原降權程序；`veyntic-guard` 真正支援 3 次早期閃退自動回滾與每次更新覆寫 `v3-prev` 備份；`install.rs` 統一 `Veyntic.exe`／`Veyntic.lnk`、修復含空白無引號啟動路徑與停用自啟動殘留。

### 3. 邊界與體驗修補（P2）
- 縮放 `size > 100%` 浮動面板高度單位換算與 `Win+N` 保留右側時鐘開啟位置。
- 底緣 `Seam` 支援 `BehindWindow` 非置頂降級且於桌面（`Win+D`）正確隱藏；例外規則支援混合大小寫 `.Exe` 與跨螢幕退讓，清空規則立即關閉 `wins::FOLLOW`。
- 膠囊通知毫秒到期邊界必清、背景通知遵守請勿打擾／專注／遊戲中、更新鈕防重入、系統匣自身圖示快取與關閉面板自動清空未送出 API Key 草稿。

---

- 跨裝置快傳雙向文字傳送（手機傳文字自動複製剪貼簿＋LocalSend 裝置清單一鍵「傳文字」）。
- 右側時鐘點擊就地從右側展開首頁／行事曆（不再從左側跳出）、外觀頁一鍵開啟 Windows 透明效果、獨立「搜尋」圓角膠囊島嶼、LocalSend 自動帶入電腦名稱 `Veyntic (<電腦名稱>)`。

- 右側時鐘點擊就地從右側展開首頁／行事曆、外觀頁一鍵開啟 Windows 透明效果、獨立「搜尋」圓角膠囊島嶼、LocalSend 自動帶入電腦名稱 `Veyntic (<電腦名稱>)`。

- 獨立「搜尋」圓角膠囊區塊（`Island::Search`）、開始／搜尋選單就地展開、跨裝置快傳 LocalSend 自動帶入電腦名稱 `Veyntic (<電腦名稱>)` 並支援即時自訂暱稱。

- 執行檔內嵌 7 尺寸高解析度 Veyntic 專屬圖示與 Manifest，並於快速設定「背景執行中」首位顯示 Veyntic 系統匣圖示。

- 螢幕底緣 2px 無縫遮色層（消除 Chromium／Antigravity 淺色白線且不影響 `ABS_AUTOHIDE`）。
- 「大小」滑桿與主選單／彈出面板縮放解耦（選單永遠保持原生 100% DPI 清晰不變小）。
- 更新完成自動重啟（`veyntic-guard` 更名閃避 `*.old`）與開機自啟動自動遷移。
- 快傳三合一（文字／照片／檔案）與手機 `.heic`／`.heif` 照片自動轉 `.jpg`（保留 EXIF 正確方向）。
- 例外隱藏工作列切換視窗即恢復、液態玻璃外觀、品牌獨立為 `Veyntic`（嚴守 GPLv3）、可選隱藏原生右下角通知橫幅、即時字幕視窗修復、Antigravity AI 額度與播放音樂即時同步歌詞。

---

## 發行檔案與校驗資訊

| 檔案名稱 | 大小 | SHA-256 |
| :--- | :--- | :--- |
| `Veyntic-win-v3.7.4-rust-x64.zip` | `2,601,097 bytes`（2.48 MB） | `9152a403accd26383b30a83166ad0adccfafd0600a1f3c32af1a9e57d51f539c` |

壓縮包內含：`Veyntic.exe`、`veyntic-guard.exe`、`LICENSE`（GNU GPLv3）、`NOTICE`。
