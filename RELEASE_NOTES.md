# Veyntic v3.7.4 發行說明

**版本**：`v3.7.4`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.4 新功能與修復

1. **執行檔正式內嵌 7 尺寸高解析度 Veyntic 專屬圖示與 Manifest**
   - 新增官方 7 尺寸 PNG-in-ICO 資產（16／24／32／48／64／128／256px）`crates/shell/res/veyntic.ico`。
   - 於 `build.rs` 實作零外部依賴的純 Rust Win32 x64 COFF `.rsrc` 嵌入器（即使未安裝 `rc.exe`／`windres.exe` 亦能直接由 `ld.lld` 連結），讓 `Veyntic.exe` 在 Windows 開始功能表、搜尋結果、檔案總管、工作管理員與捷徑皆顯示高解析度 Veyntic 專屬圖示。
2. **「背景執行中」區塊首位顯示 Veyntic 系統匣圖示**
   - 在快速設定的「背景執行中」區塊首位常駐顯示 Veyntic 專屬圖示，滑鼠懸停顯示版本與提示，**左鍵開啟設定、右鍵直接叫出 Veyntic 工作列選單**。

## 完整包含先前所有更新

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
