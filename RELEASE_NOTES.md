# Veyntic v3.7.0 發行說明

**版本**：`v3.7.0`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## 本版重點（v3.7.0 升級衝刺）

1. **快傳三合一（文字／照片／檔案）**
   - 新增純 Rust Win32 剪貼簿讀取（文字與圖片 `CF_DIB`/`CF_DIBV5` → 無依賴 PNG）。
   - Web Drop 手機行動網頁升級：支援圖片內嵌縮圖預覽與下載原圖、文字一鍵複製，以及手機端選取照片／檔案／傳送文字上傳區。
   - 主面板快傳卡補齊 `[傳檔案]` `[傳照片]` `[傳文字]` 與 `[貼上剪貼簿]`。
2. **可選隱藏 Windows 原生右下角通知橫幅**
   - 採用非破壞性 Win32 `SetWinEventHook(EVENT_OBJECT_SHOW)` 隱藏原生右下角通知彈窗（**絕不修改 `ToastEnabled` 登錄檔**），通知照常完整送達 Veyntic 底部膠囊。
3. **品牌獨立化為 `Veyntic`**
   - 全面更新使用者可見名稱、視窗標題、托盤提示與繁中語系為 `Veyntic`，歡迎頁換上全新 **Veyntic 幾何標誌**。
   - 獨立設定目錄升級為 `%LOCALAPPDATA%\Veyntic\`，首次啟動自動自 `%LOCALAPPDATA%\Smooth\` 一次性無痛遷移既有排版與待辦（不刪原檔）。
   - 設定頁「關於」保留完整 GNU GPLv3 上游歸屬聲明。
4. **修復即時字幕「開啟後沒有視窗」問題**
   - 修正懸浮字幕條初始 `last_voice` 過期導致一開啟即 `alpha = 0` 的問題。
   - 開啟瞬間即刻顯示清晰圓角毛玻璃狀態視窗（含連線中、已連線與清楚中文錯誤訊息），並依據 `SPI_GETWORKAREA` 確保視窗位於可見工作區內。
5. **AI 額度監控新增 Antigravity**
   - 提供合法乾淨的本機 `antigravity-quota.json` 讀寫與手動校準介面（絕不探測未公開私有介面），可顯示於懸浮列 AI 額度島嶼。
6. **播放音樂即時同步歌詞**
   - 雙軌按需啟停：相容既有瀏覽器擴充（`127.0.0.1:47391`）推送，或免外掛自動透過公開 **LRCLIB API** 查詢同步 LRC 歌詞，於底部媒體膠囊副標行（鎖高不變大）與主面板媒體卡即時同步顯示。
7. **真正的液態玻璃（Liquid Glass）外觀**
   - 啟用 `Backdrop::Live` 即時背景模糊與色彩鮮活度增強，大幅降低遮蔽型霧白底色不透明度，並繪製雙角度菲涅耳高光邊框（Specular Fresnel Rim）與頂部微折射光帶，套用於工作列島嶼與主面板卡片。
8. **體驗與穩定度修復**
   - **消除螢幕底部白線**：移除底緣 `input` 感應帶視窗多餘的 HostBackdrop 與 DWM 邊框繪製，並於隱藏 Windows 11 原生工作列時同步套用 DWM 去邊框／隱形（退出時完整還原）。
   - **快傳 HEIC 自動轉 JPG**：LocalSend 與掃碼快傳收到手機 `.heic` / `.heif` 照片時，自動以 Windows WIC 依 EXIF 方向轉成通用 `.jpg`（品質 92%，可於設定頁開關，轉換失敗時保留原檔）。
   - **例外隱藏工作列切換視窗即恢復**：修正設定特定軟體（如 Antigravity）隱藏工作列後，未最小化即無法於切換至其他視窗或桌面時滑回的問題。

---

## 發行檔案與校驗資訊

| 檔案名稱 | 大小 | SHA-256 |
| :--- | :--- | :--- |
| `Veyntic-win-v3.7.0-rust-x64.zip` | `2,446,316 bytes`（2.33 MB） | `9d06eb7b4892f49596f5e2179697fe8b1e85f9f66ce911982a33019b221dd19c` |

壓縮包內含：`Veyntic.exe`、`veyntic-guard.exe`、`LICENSE`（GNU GPLv3）、`NOTICE`。
