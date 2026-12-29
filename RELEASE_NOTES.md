# Veyntic v3.7.1 發行說明

**版本**：`v3.7.1`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.1 關鍵修復

1. **徹底根除螢幕最底部 2px 白線（`#F3F3F3`）**
   - 原本隱藏 Windows 原生工作列時將其切為 `ABS_AUTOHIDE`，會觸發 Chromium／Electron 視窗（Antigravity、Chrome、Edge、VS Code 等）最大化時於底緣裁出 2px 非工作區白線。
   - 現改為關閉 `ABS_AUTOHIDE` 並直接透過 `SPI_SETWORKAREA` 精準管理螢幕工作區，最大化視窗完整貼合螢幕底緣零白線；退出程式或崩潰時仍完整還原原本工作列與自動隱藏狀態。
2. **修復線上更新完成後不會自動重啟的問題**
   - `veyntic-guard` 新增「更名閃避執行中檔案（`*.old`）＋ 延長 5 秒重試」機制，徹底解決原本被 `--watch` 背景守護行程鎖定執行檔而導致覆寫失敗、未自動啟動新版的問題，並自動清理舊 `.old` 檔案。
   - 支援舊版以 `smooth.exe` 檔名安裝的使用者原地升級並以脫離程序方式穩定重啟。
3. **修復開機自動啟動遷移**
   - 啟動時自動將舊版 `HKCU\...\Run\Smooth` 鍵值無痛遷移至 `Veyntic` 並修正指向最新 `Veyntic.exe` 路徑；關閉自啟動時同步清理舊鍵值不留殘餘。

---

## 完整包含 v3.7.0 升級重點

- **快傳三合一（文字／照片／檔案）與 HEIC 自動轉 JPG**：支援剪貼簿截圖／文字直傳，以及手機透過 LocalSend 或掃碼快傳送來的 `.heic`／`.heif` 照片自動以 Windows WIC 依 EXIF 正確方向轉為通用 `.jpg`（品質 92%，設定頁可開關）。
- **例外軟體隱藏工作列切換視窗即恢復**：改為依前景焦點視窗判定，切換至其他視窗或桌面立即滑回工作列。
- **真正的液態玻璃（Liquid Glass）外觀**：支援關閉 Windows 透明效果時自動以桌布折射模糊＋雙角度菲涅耳高光邊框維持晶透質感。
- **品牌獨立為 `Veyntic`（嚴守 GPLv3 歸屬）**、**可選隱藏原生右下角通知橫幅**、**即時字幕視窗修復**、**Antigravity AI 額度**與**播放音樂即時同步歌詞**。

---

## 發行檔案與校驗資訊

| 檔案名稱 | 大小 | SHA-256 |
| :--- | :--- | :--- |
| `Veyntic-win-v3.7.1-rust-x64.zip` | `2,450,801 bytes`（2.34 MB） | `d15af83559c928151116585b3eb77b017cf55a65f258b4ceca1f4a7e795966c2` |

壓縮包內含：`Veyntic.exe`、`veyntic-guard.exe`、`LICENSE`（GNU GPLv3）、`NOTICE`。
