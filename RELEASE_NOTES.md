# Veyntic v3.7.7 發行說明

**版本**：`v3.7.7`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.7 跨裝置快傳雙向文字完整修復

1. **手機 → 電腦傳文字：收到自動複製剪貼簿＋即時通知（LocalSend 與掃碼快傳雙軌）**
   - 修復先前收到手機傳來的文字後未寫入系統剪貼簿也未跳通知的問題；現在無論透過 **LocalSend App**（含短文字與長純文字）或 **手機掃碼網頁** 傳文字至電腦，都會**立刻自動寫入 Windows 剪貼簿**（可直接 `Ctrl+V` 貼上）並於底部膠囊顯示通知。
2. **電腦 → 手機傳文字：LocalSend 裝置清單新增一鍵「傳文字」**
   - 每台在線的 LocalSend 裝置列皆提供 **`[傳文字]`** 與 **`[傳檔案]`** 雙按鈕：點擊 **`[傳文字]`** 會優先直傳「傳文字」輸入框內容，若輸入框空白則自動讀取電腦剪貼簿文字直傳手機；掃碼網頁亦照常支援「傳文字」與「貼上剪貼簿」一鍵複製。

## 完整包含先前所有更新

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
