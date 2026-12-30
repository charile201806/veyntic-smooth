# Veyntic v3.7.9 發行說明

**版本**：`v3.7.9`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.9 關鍵 Bug 根治

1. **真正根治「點右側時鐘卻從左側展開」**
   - 查出 `acts.rs` 在 `Act::Toggle` 分支於 `floating_panels = false` 時把 `at.from` 點擊座標丟棄成 `None`，導致 `v3.7.6` 在 `app.rs::open()` 的來源島嶼判斷根本拿不到實際點擊位置。
   - 現已修正 `acts.rs` 保留 `What::Home` 與 `What::Start` 的實際點擊座標 `at.from`：點右側時鐘確實從右側狀態島展開，點左側動態島才從左側展開。
2. **修復 LocalSend 收到文字按「接收」不會複製與未進「剪貼簿」分頁**
   - 相容官方 LocalSend 傳送文字時可能採用的 `text/plain`、`text/plain; charset=utf-8`、`text`、`txt` 或附 `preview` 的 `.txt` 格式，並在待確認通知直接顯示文字摘要。
   - 點擊「接收」後立即排程 120ms 快速拉取（不再等待 1 秒輪詢），收到文字時**同時寫入 Windows 系統剪貼簿（含 fallback 重試）與 Veyntic 主面板「剪貼簿」清單最頂端**，立刻可 `Ctrl+V` 貼上也能在「剪貼簿」分頁看到。
3. **順帶根治 iPhone／Android LocalSend 傳照片與影片被截斷成 3876 bytes 的 Bug**
   - 官方 LocalSend 採用 `Transfer-Encoding: chunked`（不含 `Content-Length`）上傳檔案，導致先前只收到首個緩衝區（約 3876 bytes）；現已完整實作 HTTP/1.1 分塊解碼（並於無 `Content-Length` 時退回 `desc.size`），讓照片、影片與 HEIC→JPG 轉換皆能 100% 完整接收。

## 完整包含先前所有更新

- Windows 11 Build `26100+`（`ShellHost.exe`）原生右下角通知橫幅隱藏、LocalSend 裝置列一鍵「傳文字」、獨立「搜尋」區塊島嶼、LocalSend 自動帶入電腦名稱 `Veyntic (<電腦名稱>)`。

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
