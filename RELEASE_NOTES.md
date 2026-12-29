# Veyntic v3.7.3 發行說明

**版本**：`v3.7.3`（基於開源專案 [`fursonek/smooth`](https://github.com/fursonek/smooth) 深度擴充）  
**授權條款**：GNU General Public License v3.0（完整修改後原始碼：[`charile201806/veyntic-smooth`](https://github.com/charile201806/veyntic-smooth)）

---

## v3.7.3 新功能與修復

1. **螢幕底緣 2px 無縫遮色層（徹底消除 Chromium／Antigravity 淺色白線）**
   - 完整保留穩定的 Windows 原生 `ABS_AUTOHIDE` 策略（絕不與 Explorer 互搶工作區、不留白、不跳動）。
   - 於有最大化視窗且非全螢幕獨佔（遊戲／影片）時，自動取樣螢幕倒數第 3 列（`y = m.h - 3`）的真實畫面像素並以 `UpdateLayeredWindow` 原子延展填滿最底緣 2px；滑鼠完全穿透不影響靠底呼出工作列，且自動位於工作列下方，無論深色或淺色視窗皆逐像素無縫貼合。
2. **「大小」縮放與主選單／彈出面板解耦（字體永遠銳利清晰）**
   - 在 **設定 → 一般 → 大小** 調小工作列時，僅縮放底部工作列島嶼，主選單（首頁／工具／通知／待辦）、設定頁、快速設定、右鍵選單與視窗預覽皆維持 Windows 原生 100% DPI 渲染，不再跟著縮小或變模糊。

## 完整包含先前所有更新

- 更新完成自動重啟（`veyntic-guard` 更名閃避 `*.old`）與開機自啟動自動遷移。
- 快傳三合一（文字／照片／檔案）與手機 `.heic`／`.heif` 照片自動轉 `.jpg`（保留 EXIF 正確直橫方向）。
- 例外隱藏工作列切換視窗即恢復、液態玻璃外觀、品牌獨立為 `Veyntic`（嚴守 GPLv3）、可選隱藏原生右下角通知橫幅、即時字幕視窗修復、Antigravity AI 額度與播放音樂即時同步歌詞。

---

## 發行檔案與校驗資訊

| 檔案名稱 | 大小 | SHA-256 |
| :--- | :--- | :--- |
| `Veyntic-win-v3.7.3-rust-x64.zip` | `2,451,775 bytes`（2.34 MB） | `121b381a18bfcc4cf67ad8c045c3d7838a4ce195cd9ef1045edc6fc08cd128e1` |

壓縮包內含：`Veyntic.exe`、`veyntic-guard.exe`、`LICENSE`（GNU GPLv3）、`NOTICE`。
