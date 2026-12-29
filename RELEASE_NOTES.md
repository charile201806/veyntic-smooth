# Veyntic v3.7.6 發行說明

**版本**：`v3.7.6`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.6 體驗修復

1. **修正點擊右側「時鐘與狀態」卻從左側動態島跳出視窗的問題**
   - 原本點擊右側時鐘開啟首頁／行事曆（`What::Home`）時，系統固定從 `Island::Pill`（左側動態島）長出面板，導致「點右邊卻從左邊跳出來」。
   - 現改由 `Panel` 記錄實際點擊的來源島嶼：點右側時鐘就從右側狀態島就地展開，點左側動態島才從左側展開，完全符合直覺。
2. **外觀頁加入「開啟 Windows 透明效果」一鍵跳轉按鈕**
   - 當 Windows 系統關閉透明效果時，液態玻璃會自動改採桌布折射（呈現桌面桌布色調）；現在可在「**設定 → 外觀**」一鍵跳轉至 Windows 色彩設定開啟透明效果，立即啟用後方視窗即時折射。

## 完整包含先前所有更新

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
