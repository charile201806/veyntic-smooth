# Veyntic v3.7.5 發行說明

**版本**：`v3.7.5`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.5 新功能與體驗升級

1. **獨立「搜尋」區塊島嶼（`Island::Search`）**
   - 工作列新增獨立的圓角膠囊「搜尋」區塊（放大鏡圖示＋搜尋提示文字），可在「**設定 → 島嶼 → 搜尋**」自由開啟並擺放至左／中／右側或直接拖曳排序；點擊即刻開啟搜尋並聚焦輸入框。
2. **修正選單彈出位置反直覺（點擊處正上方就地展開）**
   - 修正開始／搜尋選單先前會借用中間動態島（`Pill`）展開導致「點在這裡、卻從別的地方長出來」的問題；現在點擊開始按鈕或獨立搜尋區塊時，選單一律直接從點擊來源正上方就地展開，且不會擠動工作列。
3. **跨裝置快傳 LocalSend 多台電腦自動辨識與即時自訂名稱**
   - LocalSend 與 Web Drop 預設顯示名稱不再全部寫死為 `Veyntic PC`，改為自動帶入系統主機名稱 **`Veyntic (<電腦名稱>)`**，讓多台安裝 Veyntic 的電腦一眼就能區分。
   - 支援在「**設定 → Veyntic → 跨裝置快傳偏好 → 區網裝置顯示名稱**」自訂暱稱（按 Enter 即時熱更新並重發區網廣播，清空可自動還原電腦名稱），並在主面板工具頁直接顯示目前廣播名稱。

## 完整包含先前所有更新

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
