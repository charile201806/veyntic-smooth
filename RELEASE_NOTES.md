# Veyntic v3.9.1 發行說明

**版本**：`v3.9.1`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.9.1 搜尋體驗改善

1. **搜尋未輸入前顯示「最近搜尋」（仿 Windows 原生搜尋）**
   - 打開搜尋／開始面板尚未輸入關鍵字時，於最上方顯示 2 欄最多 6 筆的「最近搜尋」清單（支援圖示顯示、點擊直接啟動／填入搜尋詞、單筆 `×` 移除與右上角「清除」按鈕）。
   - 持久化儲存於 `habits.json`（向下相容舊格式，首次升級會自動從既有 `picks` 轉換最近紀錄），保留上限 12 筆並自動去重置頂。
2. **修正從搜尋開啟 PowerShell 預設工作目錄改回 `C:\Windows\System32`**
   - 透過搜尋或開始功能表啟動 `powershell.exe`、`powershell_ise.exe`、`pwsh.exe`、`cmd.exe`（含一般啟動與 `Ctrl+Enter` 系統管理員啟動）以及無實體父目錄之 URI／AppsFolder 項目時，強制指定系統目錄 `C:\Windows\System32` 為 `ShellExecuteW` 的 `lpDirectory`，不再繼承 Smooth／Veyntic 所在資料夾。

---

## v3.9.0 全方位 38 項桌面效率與系統擴充功能大升級

### 1. 補齊 3 處核心接線與清零全部編譯警告
- **即時字幕動態樣式即時生效（`overlay.rs`）**：調整字級（16～36px）、底色透明度（80～245）與原文顯示開關後，立即重繪懸浮字幕視窗。
- **即時字幕雙軌麥克風混音（`audio.rs`）**：支援可選開啟 `eCapture` 麥克風採集與軟限幅混音（失敗自動降級純系統 loopback）。
- **螢幕拓撲自動切換配置檔（`app.rs::rebuild()`）**：外接／拔除螢幕時自動依綁定套用單螢幕或多螢幕工作列配置檔（含防重入保護）。
- **清理全部 `dead_code` 警告**：為 `ClearTransferHistory`、`SaveProfileNow`、`UndoSnap`、`RestoreLayout`、`ShelfSendAllToTransfer` 與 `transfer_available_ips` 補齊真實 UI 入口。

### 2. 生產力、AI、待辦與台灣在地化
- **#1 剪貼簿 AI 摘要／翻譯**：複用 DPAPI Gemini API Key 與 HTTPS WinHTTP `x-goog-api-key` 標頭，一鍵背景處理並回傳剪貼簿。
- **#4 指令面板自然語言定時提醒**：支援 `10m 關火`、`15分 開會`、`1.5h 喝水` 等語法（5 秒～24 小時）。
- **#5 待辦事項重複週期與子任務**：支援 `@每日/@每週/@每月` 與 `標題 / 子項1; 子項2`，勾選完成自動推進下一期（向下相容 `todos.json`）。
- **#6 工作階段時間軸日誌**：被動記錄完成待辦與計時器，支援一鍵匯出今日 Markdown 回顧。
- **#7 會議前 3 分鐘自動提醒**、**#8 短時間連續複製智慧合併清單**、**#9 檔案暫存架批量重命名＋防覆蓋＋單次撤銷**。
- **#48 台灣農曆／節日／紀念日倒數膠囊**：內建 2025～2050 離線農曆換算與春節／端午／中秋／國慶／自訂紀念日倒數。

### 3. 視窗、簡報、音訊與浮動工具
- **#3 離線螢幕 OCR 表格偵測轉 Markdown / CSV**（依 `OcrWord` 座標聚類，CSV 防公式注入）。
- **#13 Boss Key 一鍵隱身／還原（`Ctrl+Alt+B`）**（納入 `emergency_restore()` 崩潰退出必還原）。
- **#14 跨螢幕滑鼠指標瞬間置中跳躍（`Ctrl+Alt+J`）**、**#16 新開 App 自動指派副螢幕**、**#19 寬螢幕三分／五分版面（25/50/25、40/60、左/右 2/3）**。
- **#21 迷你專輯封面懸浮角標**、**#22 音訊輸出裝置一鍵輪替（喇叭⇄耳機）**、**#23 麥克風靜音紅點浮窗與全域快捷鍵（`Ctrl+Shift+M`）**、**#25 簡報倒數計時浮動角標**。
- **#26 簡報聚光燈遮罩（Spotlight Cursor）**、**#27 螢幕畫筆標註模式（Screen Annotate）**、**#28 純 Rust 白噪音／專注環境音生成器（粉紅／深棕／雨聲）**。

### 4. 快傳、網路、個人化與備份
- **#30 藍牙耳機電量 ≤20% 主動膠囊提醒**、**#31 快傳收檔依副檔名自動分類子資料夾**、**#32 Web Drop 跟隨手機深淺色＋PWA Manifest/SVG Icon**。
- **#33 LocalSend 常用裝置釘選置頂與自訂別名**、**#34 傳輸完成可選提示音效**、**#36 檔案 SHA-256 校驗與自動比對剪貼簿預期雜湊**。
- **#37 本機圖片漸進壓縮至指定 KB 與 3×3 九宮格切圖**、**#38 文字／網址離線 QR Code 置頂浮窗**。
- **#39 網路斷線／恢復邊緣提示**、**#40 區網延遲測速與按需公網 IP 查詢**。
- **#41 主題配色 JSON 匯出／匯入**、**#42 依時間自動切換深淺色主題**、**#43 低電量（<20%）自動降耗模式**、**#45 自訂工作列膠囊左側徽章圖示**。
- **#46 設定變更即時復原（Undo）堆疊**、**#47 診斷頁顯示啟動耗時與記憶體佔用**、**#49 插拔電源提示智慧省電模式**、**#50 一鍵打包備份 `veyntic-backup.json`（嚴格排除 `secrets.bin` 金鑰）**。

### 5. 深度 BUG 掃描修復
- 修復會議前 3 分鐘提醒秒／分鐘單位錯位（`ev.start - st.now`）。
- 將 `RunLatencyCheck`、`FetchPublicIpOnce`、`StashAiAssist`、`StartScreenAnnotate`、`ScreenOcrTableCapture`、`ComputeFileHash`、`QuickImageCompressKb`、`QuickImageGrid3x3` 全數移至背景非同步執行緒，徹底消除 UI 阻塞。
- 修復 `poll_ext()` 收到檔案時漏播提示音效、`ToggleTimerCorner` 無計時器時自動啟動 5 分鐘倒數、`mini_widgets.rs` `HTCAPTION` 拖曳吞掉點擊切換回呼。
- 修正 `secret_guard.rs` 單元測試樣本字串組裝方式，順利通過 `Check-Privacy.ps1` 零風險檢查。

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
