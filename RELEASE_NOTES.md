# Veyntic v3.7.2 發行說明

**版本**：`v3.7.2`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.2 緊急修復

- **還原穩定的工作區管理（修復 v3.7.1 底部留白與視窗跳動）**：還原原生工作列 `ABS_AUTOHIDE` 策略，不再與 Windows 11 Explorer 互搶 `SPI_SETWORKAREA` 工作區高度。

## 保留並包含先前全部修復與升級

- **更新完成自動重啟**：`veyntic-guard` 支援更名閃避執行中檔案（`*.old`）＋ 5 秒重試＋獨立脫離程序啟動，並相容舊版 `smooth.exe` 原地升級。
- **開機自動啟動遷移**：啟動時自動將舊版 `Smooth` 自啟動鍵值遷移至 `Veyntic` 並更新路徑。
- **快傳三合一（文字／照片／檔案）與 HEIC 自動轉 JPG**：LocalSend 與掃碼快傳收到手機 `.heic`／`.heif` 照片時自動以 Windows WIC 依 EXIF 正確方向轉為通用 `.jpg`（品質 92%，設定頁可開關）。
- **例外隱藏工作列切換視窗即恢復**：改為依前景焦點視窗判定，切換至其他視窗或桌面立即滑回工作列。
- **真正的液態玻璃（Liquid Glass）外觀**、**品牌獨立為 `Veyntic`（嚴守 GPLv3 歸屬）**、**可選隱藏原生右下角通知橫幅**、**即時字幕視窗修復**、**Antigravity AI 額度**與**播放音樂即時同步歌詞**。

---

## 發行檔案與校驗資訊

| 檔案名稱 | 大小 | SHA-256 |
| :--- | :--- | :--- |
| `Veyntic-win-v3.7.2-rust-x64.zip` | `2,449,482 bytes`（2.34 MB） | `199efb215e5de2421d6a73a440fb8dc148e105f4544b36a531c4fa679b1ca0af` |

壓縮包內含：`Veyntic.exe`、`veyntic-guard.exe`、`LICENSE`（GNU GPLv3）、`NOTICE`。
