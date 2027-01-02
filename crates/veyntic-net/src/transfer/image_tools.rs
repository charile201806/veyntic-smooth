//! #26 離線快速圖片微處理槽（純 Windows 內建 WIC + 極簡標準 PDF 1.4 合併）。
//! - 轉檔為 JPG（品質 85%）或 PNG
//! - 完整重編碼像素自動清除所有 EXIF / GPS 隱私中繼資料
//! - 支援最大長邊等比縮放
//! - 多張圖片合併為單一 PDF 1.4 文件（零外部依賴）

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICJpegEncoder, CLSID_WICPngEncoder, GUID_WICPixelFormat24bppBGR,
    GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameDecode, IWICBitmapScaler,
    IWICFormatConverter, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::Foundation::GENERIC_WRITE;

/// 輸出圖片格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputImageFormat {
    /// 乾淨 JPG（品質 85%，完全去除 EXIF/GPS）
    JpgClean,
    /// 無損 PNG（完全去除 EXIF/GPS）
    PngClean,
}

fn ensure_com() -> bool {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() }
}

/// 透過 Windows WIC 解碼任意支援格式（JPG/PNG/BMP/GIF/HEIC/WebP 若系統有編碼器），
/// 可選長邊縮放並重新編碼為不含任何 EXIF/GPS 的乾淨 JPG 或 PNG 位元組。
pub fn transcode_image_to_bytes_wic(
    input: &Path,
    format: OutputImageFormat,
    max_edge: Option<u32>,
) -> Result<(Vec<u8>, u32, u32), String> {
    let did_init = ensure_com();
    let res = unsafe { transcode_inner(input, format, max_edge) };
    if did_init {
        unsafe { CoUninitialize() };
    }
    res
}

unsafe fn transcode_inner(
    input: &Path,
    format: OutputImageFormat,
    max_edge: Option<u32>,
) -> Result<(Vec<u8>, u32, u32), String> {
    let factory: IWICImagingFactory = CoCreateInstance(
        &windows::Win32::Graphics::Imaging::CLSID_WICImagingFactory,
        None,
        CLSCTX_INPROC_SERVER,
    )
    .map_err(|e| format!("初始化 WIC 工廠失敗：{e}"))?;

    let path_h = HSTRING::from(input.to_string_lossy().as_ref());
    let decoder = factory
        .CreateDecoderFromFilename(
            PCWSTR(path_h.as_ptr()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
        .map_err(|e| format!("無法解碼圖片：{e}"))?;
    let frame: IWICBitmapFrameDecode = decoder
        .GetFrame(0)
        .map_err(|e| format!("無法讀取圖片影格：{e}"))?;

    let mut w = 0u32;
    let mut h = 0u32;
    frame
        .GetSize(&mut w, &mut h)
        .map_err(|e| format!("無法取得圖片尺寸：{e}"))?;
    if w == 0 || h == 0 {
        return Err("圖片尺寸為 0".into());
    }

    let (target_w, target_h) = if let Some(max_e) = max_edge {
        let longest = w.max(h);
        if longest > max_e && max_e >= 64 {
            let ratio = max_e as f64 / longest as f64;
            (
                ((w as f64 * ratio).round() as u32).max(1),
                ((h as f64 * ratio).round() as u32).max(1),
            )
        } else {
            (w, h)
        }
    } else {
        (w, h)
    };

    let converter: IWICFormatConverter = factory
        .CreateFormatConverter()
        .map_err(|e| format!("建立格式轉換器失敗：{e}"))?;
    let dst_pf = match format {
        OutputImageFormat::JpgClean => &GUID_WICPixelFormat24bppBGR,
        OutputImageFormat::PngClean => &GUID_WICPixelFormat32bppBGRA,
    };
    if target_w != w || target_h != h {
        let scaler: IWICBitmapScaler = factory
            .CreateBitmapScaler()
            .map_err(|e| format!("建立縮放器失敗：{e}"))?;
        scaler
            .Initialize(&frame, target_w, target_h, WICBitmapInterpolationModeFant)
            .map_err(|e| format!("圖片縮放失敗：{e}"))?;
        converter
            .Initialize(
                &scaler,
                dst_pf,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("轉換像素格式失敗：{e}"))?;
    } else {
        converter
            .Initialize(
                &frame,
                dst_pf,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("轉換像素格式失敗：{e}"))?;
    }

    let stream = CreateStreamOnHGlobal(windows::Win32::Foundation::HGLOBAL::default(), true)
        .map_err(|e| format!("建立記憶體串流失敗：{e}"))?;
    let clsid = match format {
        OutputImageFormat::JpgClean => &CLSID_WICJpegEncoder,
        OutputImageFormat::PngClean => &CLSID_WICPngEncoder,
    };
    let encoder = factory
        .CreateEncoder(clsid, std::ptr::null())
        .map_err(|e| format!("建立圖片編碼器失敗：{e}"))?;
    encoder
        .Initialize(&stream, windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache)
        .map_err(|e| format!("初始化編碼器失敗：{e}"))?;
    let mut enc_frame = None;
    let mut props = None;
    encoder
        .CreateNewFrame(&mut enc_frame, &mut props)
        .map_err(|e| format!("建立編碼影格失敗：{e}"))?;
    let enc_frame = enc_frame.ok_or_else(|| "編碼影格為空".to_string())?;
    if matches!(format, OutputImageFormat::JpgClean) {
        if let Some(bag) = props {
            let mut name_buf: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let opt = windows::Win32::System::Com::StructuredStorage::PROPBAG2 {
                pstrName: windows::core::PWSTR(name_buf.as_mut_ptr()),
                ..Default::default()
            };
            let val = windows::Win32::System::Variant::VARIANT::from(0.85f32);
            let _ = bag.Write(1, &opt, &val);
        }
    }
    enc_frame
        .Initialize(None)
        .map_err(|e| format!("初始化影格失敗：{e}"))?;
    enc_frame
        .SetSize(target_w, target_h)
        .map_err(|e| format!("設定輸出尺寸失敗：{e}"))?;
    let mut pf = *dst_pf;
    let _ = enc_frame.SetPixelFormat(&mut pf);
    enc_frame
        .WriteSource(&converter, std::ptr::null())
        .map_err(|e| format!("寫入像素資料失敗：{e}"))?;
    enc_frame.Commit().map_err(|e| format!("提交影格失敗：{e}"))?;
    encoder.Commit().map_err(|e| format!("提交編碼器失敗：{e}"))?;

    // 讀回記憶體串流
    let mut stat = windows::Win32::System::Com::STATSTG::default();
    stream
        .Stat(&mut stat, windows::Win32::System::Com::STATFLAG_NONAME)
        .map_err(|e| format!("讀取串流大小失敗：{e}"))?;
    let size = stat.cbSize as usize;
    let _ = stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None);
    let mut out = vec![0u8; size];
    let mut read = 0u32;
    let _ = stream.Read(out.as_mut_ptr() as *mut _, size as u32, Some(&mut read));
    out.truncate(read as usize);
    let _ = GENERIC_WRITE;
    Ok((out, target_w, target_h))
}

/// 處理單張圖片並輸出至指定路徑（自動去 EXIF/GPS）。
pub fn process_image_wic(
    input: &Path,
    output: &Path,
    format: OutputImageFormat,
    max_edge: Option<u32>,
) -> Result<PathBuf, String> {
    let (bytes, _, _) = transcode_image_to_bytes_wic(input, format, max_edge)?;
    if let Some(parent) = output.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(output, &bytes).map_err(|e| format!("寫入輸出圖片失敗：{e}"))?;
    Ok(output.to_path_buf())
}

/// 將多張已解碼 JPEG 影像位元組封裝為標準 PDF 1.4 文件（純 Rust 零外部依賴）。
pub fn build_pdf_from_jpegs(jpegs: &[(Vec<u8>, u32, u32)]) -> Result<Vec<u8>, String> {
    if jpegs.is_empty() {
        return Err("沒有可合併的圖片".into());
    }
    let mut pdf = Vec::new();
    let mut offsets: Vec<usize> = vec![0]; // index 0 unused

    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let n_pages = jpegs.len();
    // 物件配置：
    // 1: Catalog, 2: Pages
    // 每頁 3 個物件：Page (3 + 3*i), Content (4 + 3*i), Image XObject (5 + 3*i)
    let push_obj = |buf: &mut Vec<u8>, offs: &mut Vec<usize>, id: usize, body: &[u8]| {
        offs.push(buf.len());
        let header = format!("{id} 0 obj\n");
        buf.extend_from_slice(header.as_bytes());
        buf.extend_from_slice(body);
        buf.extend_from_slice(b"\nendobj\n");
    };

    push_obj(&mut pdf, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");

    let kids: String = (0..n_pages)
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    let pages_body = format!("<< /Type /Pages /Count {n_pages} /Kids [ {kids} ] >>");
    push_obj(&mut pdf, &mut offsets, 2, pages_body.as_bytes());

    for (i, (jpg, w, h)) in jpegs.iter().enumerate() {
        let page_id = 3 + i * 3;
        let content_id = 4 + i * 3;
        let img_id = 5 + i * 3;
        let pw = (*w).max(1);
        let ph = (*h).max(1);

        let page_body = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw} {ph}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>"
        );
        push_obj(&mut pdf, &mut offsets, page_id, page_body.as_bytes());

        let stream_cmd = format!("q\n{pw} 0 0 {ph} 0 0 cm\n/Im0 Do\nQ\n");
        let content_body = format!(
            "<< /Length {} >>\nstream\n{}endstream",
            stream_cmd.len(),
            stream_cmd
        );
        push_obj(&mut pdf, &mut offsets, content_id, content_body.as_bytes());

        let mut img_body = Vec::with_capacity(jpg.len() + 160);
        let head = format!(
            "<< /Type /XObject /Subtype /Image /Width {pw} /Height {ph} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            jpg.len()
        );
        img_body.extend_from_slice(head.as_bytes());
        img_body.extend_from_slice(jpg);
        img_body.extend_from_slice(b"\nendstream");
        push_obj(&mut pdf, &mut offsets, img_id, &img_body);
    }

    let xref_pos = pdf.len();
    let total_objs = offsets.len();
    let xref_head = format!("xref\n0 {total_objs}\n0000000000 65535 f \n");
    pdf.extend_from_slice(xref_head.as_bytes());
    for &off in &offsets[1..] {
        let entry = format!("{off:010} 00000 n \n");
        pdf.extend_from_slice(entry.as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {total_objs} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n"
    );
    pdf.extend_from_slice(trailer.as_bytes());
    Ok(pdf)
}

/// 將多張圖片合併輸出為單一 PDF 1.4 檔案（自動去 EXIF/GPS）。
pub fn merge_images_to_pdf(inputs: &[PathBuf], output_pdf: &Path) -> Result<PathBuf, String> {
    let mut jpegs = Vec::new();
    for p in inputs {
        let (jpg, w, h) = transcode_image_to_bytes_wic(p, OutputImageFormat::JpgClean, Some(2400))?;
        jpegs.push((jpg, w, h));
    }
    let pdf_bytes = build_pdf_from_jpegs(&jpegs)?;
    if let Some(parent) = output_pdf.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut f = fs::File::create(output_pdf).map_err(|e| format!("建立 PDF 失敗：{e}"))?;
    f.write_all(&pdf_bytes).map_err(|e| format!("寫入 PDF 失敗：{e}"))?;
    Ok(output_pdf.to_path_buf())
}

/// 計算 3×3 九宮格切圖區域 `(x, y, w, h)`（純函式）。
pub fn compute_grid_tiles(w: u32, h: u32) -> Vec<(i32, i32, i32, i32)> {
    let mut out = Vec::with_capacity(9);
    let tw = (w / 3).max(1);
    let th = (h / 3).max(1);
    for row in 0..3u32 {
        for col in 0..3u32 {
            let x = col * tw;
            let y = row * th;
            let cw = if col == 2 { w.saturating_sub(x) } else { tw };
            let ch = if row == 2 { h.saturating_sub(y) } else { th };
            out.push((x as i32, y as i32, cw.max(1) as i32, ch.max(1) as i32));
        }
    }
    out
}

/// #37 將本機圖片透過 WIC 漸進縮放壓縮至目標 KB 以下（預設 JPEG 去 EXIF）。
pub fn compress_image_to_target_kb(
    input: &Path,
    output: &Path,
    target_kb: u32,
) -> Result<(PathBuf, usize), String> {
    let limit = (target_kb.max(20) as usize).saturating_mul(1024);
    let mut best_bytes: Option<Vec<u8>> = None;
    for max_edge in [2048u32, 1600, 1280, 1024, 800, 640] {
        let (jpg, _, _) = transcode_image_to_bytes_wic(input, OutputImageFormat::JpgClean, Some(max_edge))?;
        let within = jpg.len() <= limit;
        best_bytes = Some(jpg);
        if within {
            break;
        }
    }
    let final_bytes = best_bytes.ok_or_else(|| "圖片壓縮失敗".to_string())?;
    if let Some(parent) = output.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(output, &final_bytes).map_err(|e| format!("寫入壓縮圖片失敗：{e}"))?;
    Ok((output.to_path_buf(), final_bytes.len()))
}

/// #37 將本機圖片透過 WIC 裁切為 3×3 九宮格 JPG 檔案。
pub fn slice_image_3x3_grid(input: &Path, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, IWICBitmapClipper, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
        WICRect, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::SHCreateMemStream;

    ensure_com();
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("grid");
    fs::create_dir_all(out_dir).map_err(|e| format!("建立九宮格輸出資料夾失敗：{e}"))?;
    let wide: Vec<u16> = input.to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let mut results = Vec::with_capacity(9);

    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| "建立 WIC Factory 失敗".to_string())?;
        let decoder = factory
            .CreateDecoderFromFilename(
                windows::core::PCWSTR(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|_| "無法解碼來源圖片".to_string())?;
        let frame = decoder.GetFrame(0).map_err(|_| "無法讀取圖片幀".to_string())?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).map_err(|_| "無法取得圖片尺寸".to_string())?;
        let tiles = compute_grid_tiles(w, h);
        for (idx, (tx, ty, tw, th)) in tiles.into_iter().enumerate() {
            let clipper: IWICBitmapClipper = factory
                .CreateBitmapClipper()
                .map_err(|_| "建立 WIC Clipper 失敗".to_string())?;
            let rect = WICRect { X: tx, Y: ty, Width: tw, Height: th };
            clipper
                .Initialize(&frame, &rect)
                .map_err(|_| "裁切九宮格區域失敗".to_string())?;
            let conv = factory
                .CreateFormatConverter()
                .map_err(|_| "建立 WIC 格式轉換器失敗".to_string())?;
            conv.Initialize(
                &clipper,
                &GUID_WICPixelFormat24bppBGR,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .map_err(|_| "轉換像素格式失敗".to_string())?;
            let mem_stream = SHCreateMemStream(None).ok_or_else(|| "建立記憶體串流失敗".to_string())?;
            let enc = factory
                .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
                .map_err(|_| "建立 JPEG 編碼器失敗".to_string())?;
            enc.Initialize(&mem_stream, windows::Win32::Graphics::Imaging::WICBitmapEncoderNoCache)
                .map_err(|_| "初始化 JPEG 編碼器失敗".to_string())?;
            let mut enc_frame = None;
            let mut props = None;
            enc.CreateNewFrame(&mut enc_frame, &mut props)
                .map_err(|_| "建立輸出幀失敗".to_string())?;
            let enc_frame = enc_frame.ok_or_else(|| "輸出幀為空".to_string())?;
            enc_frame.Initialize(None).map_err(|_| "初始化輸出幀失敗".to_string())?;
            enc_frame.WriteSource(&conv, std::ptr::null()).map_err(|_| "寫入九宮格像素失敗".to_string())?;
            enc_frame.Commit().map_err(|_| "提交九宮格幀失敗".to_string())?;
            enc.Commit().map_err(|_| "提交 JPEG 失敗".to_string())?;
            let out_path = out_dir.join(format!("{stem}_grid_{}.jpg", idx + 1));
            let stat = {
                let mut s = std::mem::zeroed();
                mem_stream.Stat(&mut s, windows::Win32::System::Com::STATFLAG_NONAME).map_err(|_| "Stat 失敗".to_string())?;
                s.cbSize as usize
            };
            let _ = mem_stream.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None);
            let mut buf = vec![0u8; stat];
            let mut read = 0u32;
            let _ = mem_stream.Read(buf.as_mut_ptr().cast(), stat as u32, Some(&mut read));
            buf.truncate(read as usize);
            fs::write(&out_path, &buf).map_err(|e| format!("儲存九宮格失敗：{e}"))?;
            results.push(out_path);
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_exact_3x3_grid_tiles_covering_image() {
        let tiles = compute_grid_tiles(1000, 901);
        assert_eq!(tiles.len(), 9);
        assert_eq!(tiles[0], (0, 0, 333, 300));
        assert_eq!(tiles[2], (666, 0, 334, 300));
        assert_eq!(tiles[8], (666, 600, 334, 301));
    }

    #[test]
    fn builds_valid_pdf_structure_from_jpegs() {
        let fake_jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
        let pdf = build_pdf_from_jpegs(&[(fake_jpg.clone(), 800, 600), (fake_jpg, 400, 300)]).unwrap();
        let s = String::from_utf8_lossy(&pdf);
        assert!(s.starts_with("%PDF-1.4"));
        assert!(s.contains("/Count 2"));
        assert!(s.contains("/Filter /DCTDecode"));
        assert!(s.contains("xref"));
        assert!(s.contains("%%EOF"));
    }
}
