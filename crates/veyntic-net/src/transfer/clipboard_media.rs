//! 純 Rust Win32 系統剪貼簿圖文讀取與零依賴 PNG 編碼器
//! - 讀取 `CF_UNICODETEXT` 文字
//! - 讀取 `CF_DIBV5` / `CF_DIB` 圖片並輸出標準 32-bit RGBA PNG 位元組（無第三方依賴）

use std::ffi::c_void;

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

/// #19 從系統剪貼簿讀取檔案路徑清單（`CF_HDROP`，供「貼上剪貼簿」直傳已複製的檔案）。
pub fn read_clipboard_file_paths() -> Option<Vec<std::path::PathBuf>> {
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP).is_err() {
            return None;
        }
        OpenClipboard(None).ok()?;
        let res = (|| {
            let handle = GetClipboardData(CF_HDROP).ok()?;
            let hdrop = HDROP(handle.0);
            let count = DragQueryFileW(hdrop, 0xFFFFFFFF, None);
            if count == 0 {
                return None;
            }
            let mut paths = Vec::with_capacity(count.min(256) as usize);
            for i in 0..count.min(256) {
                let len = DragQueryFileW(hdrop, i, None);
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; (len + 1) as usize];
                let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                if copied > 0 {
                    let s = String::from_utf16_lossy(&buf[..copied as usize]);
                    let p = std::path::PathBuf::from(s);
                    if p.exists() {
                        paths.push(p);
                    }
                }
            }
            if paths.is_empty() { None } else { Some(paths) }
        })();
        let _ = CloseClipboard();
        res
    }
}

/// 從系統剪貼簿讀取純文字（`CF_UNICODETEXT`）
pub fn read_clipboard_text() -> Result<String, String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return Err("剪貼簿中目前沒有文字內容。".to_string());
        }
        OpenClipboard(None).map_err(|_| "無法開啟系統剪貼簿，請稍後再試。".to_string())?;
        let res = read_clipboard_text_locked();
        let _ = CloseClipboard();
        res
    }
}

unsafe fn read_clipboard_text_locked() -> Result<String, String> {
    let handle = GetClipboardData(CF_UNICODETEXT)
        .map_err(|_| "無法讀取剪貼簿文字資料。".to_string())?;
    let hglobal = HGLOBAL(handle.0);
    let ptr = GlobalLock(hglobal) as *const u16;
    if ptr.is_null() {
        return Err("無法鎖定剪貼簿文字記憶體。".to_string());
    }
    let byte_len = GlobalSize(hglobal);
    let max_u16 = byte_len / 2;
    let slice = std::slice::from_raw_parts(ptr, max_u16);
    let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..nul_pos]);
    let _ = GlobalUnlock(hglobal);
    if text.trim().is_empty() {
        Err("剪貼簿中的文字為空白。".to_string())
    } else {
        Ok(text)
    }
}

/// 從系統剪貼簿讀取圖片（優先原生 `"PNG"` 格式，次選 `CF_DIB`，最後 `CF_DIBV5`）並輸出標準壓縮 PNG 位元組
pub fn read_clipboard_image_png() -> Result<Vec<u8>, String> {
    enum ClipPayload {
        RawPng(Vec<u8>),
        Dib(Vec<u8>),
    }
    let payload = unsafe {
        let png_fmt = windows::Win32::System::DataExchange::RegisterClipboardFormatW(windows::core::w!("PNG"));
        let has_png = png_fmt != 0 && IsClipboardFormatAvailable(png_fmt).is_ok();
        let format = if has_png {
            png_fmt
        } else if IsClipboardFormatAvailable(CF_DIB).is_ok() {
            CF_DIB
        } else if IsClipboardFormatAvailable(CF_DIBV5).is_ok() {
            CF_DIBV5
        } else {
            return Err("剪貼簿中目前沒有圖片（請先截圖或複製圖片）。".to_string());
        };
        OpenClipboard(None).map_err(|_| "無法開啟系統剪貼簿，請稍後再試。".to_string())?;
        let res = read_clipboard_dib_bytes_locked(format);
        // 複製完原始位元組後立即關閉剪貼簿，避免轉換與 PNG 編碼期間長時間鎖死系統剪貼簿
        let _ = CloseClipboard();
        let bytes = res?;
        if has_png && bytes.len() <= 64 * 1024 * 1024 && bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
            ClipPayload::RawPng(bytes)
        } else {
            ClipPayload::Dib(bytes)
        }
    };

    match payload {
        ClipPayload::RawPng(png) => Ok(png),
        ClipPayload::Dib(dib_bytes) => {
            let (width, height, rgba) = dib_to_rgba(&dib_bytes)?;
            Ok(encode_rgba_to_png(width, height, &rgba))
        }
    }
}

unsafe fn read_clipboard_dib_bytes_locked(format: u32) -> Result<Vec<u8>, String> {
    let handle = GetClipboardData(format).map_err(|_| "無法讀取剪貼簿圖片資料。".to_string())?;
    let hglobal = HGLOBAL(handle.0);
    let ptr = GlobalLock(hglobal) as *const u8;
    if ptr.is_null() {
        return Err("無法鎖定剪貼簿圖片記憶體。".to_string());
    }
    let size = GlobalSize(hglobal);
    let dib_bytes = std::slice::from_raw_parts(ptr, size).to_vec();
    let _ = GlobalUnlock(hglobal);
    Ok(dib_bytes)
}

fn extract_mask_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    let val = (pixel & mask) >> shift;
    if max_val == 255 {
        val as u8
    } else if max_val == 0 {
        0
    } else {
        ((val as u64 * 255) / (max_val as u64)) as u8
    }
}

/// 將 Windows `BITMAPINFOHEADER` / `BITMAPV4HEADER` / `BITMAPV5HEADER` DIB 轉換為由上而下的 RGBA 像素陣列
pub fn dib_to_rgba(dib: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if dib.len() < 40 {
        return Err("剪貼簿 DIB 標頭不完整。".to_string());
    }
    let header_size = read_u32_le(dib, 0) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err("不支援的剪貼簿 DIB 標頭大小。".to_string());
    }
    let width = read_i32_le(dib, 4);
    let raw_height = read_i32_le(dib, 8);
    let bit_count = read_u16_le(dib, 14);
    let compression = read_u32_le(dib, 16);
    let clr_used = read_u32_le(dib, 32) as usize;

    // 僅支援 BI_RGB (0) 與 BI_BITFIELDS (3)，拒絕 BI_JPEG (4)、BI_PNG (5) 與 RLE 壓縮格式
    if compression != 0 && compression != 3 {
        return Err(format!(
            "不支援的剪貼簿 DIB 壓縮格式（compression={}）。",
            compression
        ));
    }

    if width <= 0 || raw_height == 0 {
        return Err("剪貼簿圖片尺寸無效。".to_string());
    }
    let top_down = raw_height < 0;
    let w = width as usize;
    let h = raw_height.unsigned_abs() as usize;
    if w > 8192 || h > 8192 {
        return Err("剪貼簿圖片尺寸超過安全上限。".to_string());
    }

    // 解析 BI_BITFIELDS (3) 色彩遮罩（支援 40-byte 標頭後接 12-byte 遮罩，以及 V4/V5 內嵌遮罩）
    let mut bitfield_masks: Option<(u32, u32, u32, u32)> = None;
    let mut pixel_offset = header_size;
    if compression == 3 {
        if header_size == 40 {
            if dib.len() < 52 {
                return Err("剪貼簿 BI_BITFIELDS 遮罩資料不完整。".to_string());
            }
            let r_mask = read_u32_le(dib, 40);
            let g_mask = read_u32_le(dib, 44);
            let b_mask = read_u32_le(dib, 48);
            bitfield_masks = Some((r_mask, g_mask, b_mask, 0));
            pixel_offset = pixel_offset.saturating_add(12);
        } else if header_size >= 52 {
            let r_mask = read_u32_le(dib, 40);
            let g_mask = read_u32_le(dib, 44);
            let b_mask = read_u32_le(dib, 48);
            let a_mask = if header_size >= 56 {
                read_u32_le(dib, 52)
            } else {
                0
            };
            bitfield_masks = Some((r_mask, g_mask, b_mask, a_mask));
        }
    }
    if clr_used > 0 {
        pixel_offset = pixel_offset.saturating_add(clr_used.saturating_mul(4));
    } else if bit_count <= 8 {
        pixel_offset = pixel_offset.saturating_add((1usize << bit_count) * 4);
    }

    if pixel_offset >= dib.len() {
        return Err("剪貼簿圖片像素偏移無效。".to_string());
    }
    // 修正 Windows 自動合成 CF_DIBV5 + BI_BITFIELDS 時額外附帶的重複 12-byte 色彩遮罩偏移（避免 PrintScreen 錯位 3px）
    if compression == 3 && header_size >= 124 && bit_count == 32 && clr_used == 0 {
        let expected_32 = w.checked_mul(4).and_then(|s| s.checked_mul(h));
        if let Some(req) = expected_32 {
            if dib.len() >= pixel_offset.saturating_add(12).saturating_add(req)
                && header_size + 12 <= dib.len()
                && dib[header_size..header_size + 12] == dib[40..52]
            {
                pixel_offset += 12;
            }
        }
    }
    let src = &dib[pixel_offset..];

    match bit_count {
        32 => {
            let stride = w.checked_mul(4).ok_or_else(|| "圖片列寬溢位。".to_string())?;
            let required = stride
                .checked_mul(h)
                .ok_or_else(|| "圖片資料大小溢位。".to_string())?;
            if src.len() < required {
                return Err("32 位元 DIB 像素資料長度不足。".to_string());
            }
            let mut rgba = vec![0u8; required];
            let masks = bitfield_masks.and_then(|(rm, gm, bm, am)| {
                if rm == 0 && gm == 0 && bm == 0 {
                    None
                } else {
                    Some((rm, gm, bm, am))
                }
            });
            for dst_y in 0..h {
                let src_y = if top_down { dst_y } else { h - 1 - dst_y };
                let s_row = &src[src_y * stride..(src_y + 1) * stride];
                let d_row = &mut rgba[dst_y * stride..(dst_y + 1) * stride];
                if let Some((rm, gm, bm, am)) = masks {
                    for x in 0..w {
                        let px = u32::from_le_bytes([
                            s_row[x * 4],
                            s_row[x * 4 + 1],
                            s_row[x * 4 + 2],
                            s_row[x * 4 + 3],
                        ]);
                        d_row[x * 4] = extract_mask_channel(px, rm);
                        d_row[x * 4 + 1] = extract_mask_channel(px, gm);
                        d_row[x * 4 + 2] = extract_mask_channel(px, bm);
                        d_row[x * 4 + 3] = if am == 0 {
                            255
                        } else {
                            extract_mask_channel(px, am)
                        };
                    }
                } else {
                    for x in 0..w {
                        let b = s_row[x * 4];
                        let g = s_row[x * 4 + 1];
                        let r = s_row[x * 4 + 2];
                        let a = s_row[x * 4 + 3];
                        d_row[x * 4] = r;
                        d_row[x * 4 + 1] = g;
                        d_row[x * 4 + 2] = b;
                        d_row[x * 4 + 3] = a;
                    }
                }
            }
            // 部分 Win32 截圖來源將 32-bit DIB 的 Alpha 全填為 0，若全部為 0 則視為不透明
            if rgba.chunks_exact(4).all(|px| px[3] == 0) {
                for px in rgba.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            Ok((w as u32, h as u32, rgba))
        }
        24 => {
            if compression != 0 {
                return Err("24 位元 DIB 不支援 BI_BITFIELDS 壓縮。".to_string());
            }
            let stride = (w * 3 + 3) & !3;
            let required = stride
                .checked_mul(h)
                .ok_or_else(|| "圖片資料大小溢位。".to_string())?;
            if src.len() < required {
                return Err("24 位元 DIB 像素資料長度不足。".to_string());
            }
            let mut rgba = vec![0u8; w * h * 4];
            for dst_y in 0..h {
                let src_y = if top_down { dst_y } else { h - 1 - dst_y };
                let s_row = &src[src_y * stride..src_y * stride + w * 3];
                let d_row = &mut rgba[dst_y * w * 4..(dst_y + 1) * w * 4];
                for x in 0..w {
                    d_row[x * 4] = s_row[x * 3 + 2]; // R
                    d_row[x * 4 + 1] = s_row[x * 3 + 1]; // G
                    d_row[x * 4 + 2] = s_row[x * 3]; // B
                    d_row[x * 4 + 3] = 255; // A
                }
            }
            Ok((w as u32, h as u32, rgba))
        }
        _ => Err(format!("目前不支援 {} 位元剪貼簿圖片格式。", bit_count)),
    }
}

/// 純 Rust 零依賴 PNG 編碼器（使用標準 zlib stored blocks，瀏覽器與手機原生相容）
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let row_len = w * 4;
    let mut raw_scanlines = Vec::with_capacity((row_len + 1) * h);
    for y in 0..h {
        raw_scanlines.push(0u8); // Filter type 0 (None)
        let start = y.saturating_mul(row_len);
        let copied = if start < rgba.len() {
            let end = start.saturating_add(row_len).min(rgba.len());
            raw_scanlines.extend_from_slice(&rgba[start..end]);
            end - start
        } else {
            0
        };
        let pad = row_len.saturating_sub(copied);
        if pad > 0 {
            raw_scanlines.resize(raw_scanlines.len() + pad, 0);
        }
    }

    let zlib = zlib_store_compress(&raw_scanlines);

    let mut out = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    // PNG Signature
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    // IHDR
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // Bit depth
    ihdr[9] = 6; // Color type: RGBA
    ihdr[10] = 0; // Compression: deflate
    ihdr[11] = 0; // Filter: adaptive
    ihdr[12] = 0; // Interlace: none
    write_png_chunk(&mut out, b"IHDR", &ihdr);

    // IDAT
    write_png_chunk(&mut out, b"IDAT", &zlib);

    // IEND
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    crc = crc32_update(crc, chunk_type);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn zlib_store_compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + (data.len() / 65535 + 1) * 5 + 6);
    // zlib header: CMF=0x78 (deflate, 32K window), FLG=0x01 (check bits valid)
    out.push(0x78);
    out.push(0x01);

    let max_block = 65535usize;
    let mut offset = 0usize;
    loop {
        let remaining = data.len().saturating_sub(offset);
        let chunk_len = remaining.min(max_block);
        let is_final = offset + chunk_len >= data.len();
        out.push(u8::from(is_final));
        let len_u16 = chunk_len as u16;
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(&(!len_u16).to_le_bytes());
        if chunk_len > 0 {
            out.extend_from_slice(&data[offset..offset + chunk_len]);
        }
        offset += chunk_len;
        if is_final {
            break;
        }
    }

    let adler = adler32(data);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for i in 0..256 {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if (c & 1) != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
            t[i] = c;
        }
        t
    });
    for &b in bytes {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    const NMAX: usize = 5552;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for chunk in bytes.chunks(NMAX) {
        for &b in chunk {
            s1 += b as u32;
            s2 += s1;
        }
        s1 %= MOD_ADLER;
        s2 %= MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn read_i32_le(bytes: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

#[allow(dead_code)]
fn _keep_c_void(_: *const c_void) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_png_signature_and_chunks() {
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let png = encode_rgba_to_png(2, 2, &rgba);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 2);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 2);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn converts_bottom_up_32bit_dib_with_zero_alpha_to_opaque_rgba() {
        let mut dib = vec![0u8; 40 + 2 * 2 * 4];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // header size
        dib[4..8].copy_from_slice(&2i32.to_le_bytes()); // width = 2
        dib[8..12].copy_from_slice(&2i32.to_le_bytes()); // height = 2 (bottom-up)
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // planes = 1
        dib[14..16].copy_from_slice(&32u16.to_le_bytes()); // 32-bit
        // Bottom row (dst y=1): Blue, Green
        dib[40..44].copy_from_slice(&[255, 0, 0, 0]);
        dib[44..48].copy_from_slice(&[0, 255, 0, 0]);
        // Top row (dst y=0): Red, White
        dib[48..52].copy_from_slice(&[0, 0, 255, 0]);
        dib[52..56].copy_from_slice(&[255, 255, 255, 0]);

        let (w, h, rgba) = dib_to_rgba(&dib).expect("應成功轉換 DIB");
        assert_eq!((w, h), (2, 2));
        // Top-left 應為紅色且 alpha 補為 255
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        // Bottom-left 應為藍色且 alpha 補為 255
        assert_eq!(&rgba[8..12], &[0, 0, 255, 255]);
    }
}
