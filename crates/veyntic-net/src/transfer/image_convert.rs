//! 接收照片自動轉檔模組（HEIC / HEIF → 通用 JPEG）
//! - 透過 Windows 內建 WIC（Windows Imaging Component，`IWICImagingFactory`）解碼 HEIC/HEIF 並重新編碼為高品質 `.jpg`（品質 0.92）
//! - 自動讀取 EXIF Orientation 並依正確直橫方向旋轉，避免 iPhone 直拍照片轉檔後橫倒
//! - 安全降級：若本機缺少 HEIF 轉碼器或檔案損毀，保留原始檔案不遺失，絕不殘留損壞的 `.jpg`

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use windows::core::{w, Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR,
    IWICBitmapFrameDecode, IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom, WICBitmapTransformFlipHorizontal,
    WICBitmapTransformFlipVertical, WICBitmapTransformOptions, WICBitmapTransformRotate180,
    WICBitmapTransformRotate270, WICBitmapTransformRotate90, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{
    IPropertyBag2, PropVariantClear, PropVariantToUInt16, PROPBAG2, PROPVARIANT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::VARIANT;

use super::webdrop::build_unique_incoming_path;

/// ISO BMFF 容器中明確屬於 HEIC / HEIF 影像的品牌標記（不含通用容器 `mif1`/`msf1`）
const HEIC_EXACT_BRANDS: &[&[u8; 4]] = &[
    b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs",
];

/// 判斷檔案副檔名或 ISO BMFF 標頭是否為 HEIC / HEIF 影像（排除 major brand 為 `mif1`/`msf1` 的 AVIF）。
pub fn is_heic_file(path: &Path) -> bool {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if ext.eq_ignore_ascii_case("heic")
            || ext.eq_ignore_ascii_case("heif")
            || ext.eq_ignore_ascii_case("hif")
        {
            return true;
        }
        if ext.eq_ignore_ascii_case("avif") {
            return false;
        }
    }

    // 檢查前 64 位元組的 ISO BMFF `ftyp` box：通用 `mif1`/`msf1` 須掃描 compatible brands 排除 AVIF
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 64];
    let Ok(n) = f.read(&mut header) else {
        return false;
    };
    if n >= 12 && &header[4..8] == b"ftyp" {
        let major = &header[8..12];
        if HEIC_EXACT_BRANDS.iter().any(|b| b.as_slice() == major) {
            return true;
        }
        if major == b"avif" || major == b"avis" {
            return false;
        }
        if major == b"mif1" || major == b"msf1" {
            let box_len = (u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize).min(n);
            let mut has_heic = false;
            let mut off = 16usize;
            while off + 4 <= box_len {
                let compat = &header[off..off + 4];
                if compat == b"avif" || compat == b"avis" {
                    return false;
                }
                if HEIC_EXACT_BRANDS.iter().any(|b| b.as_slice() == compat) {
                    has_heic = true;
                }
                off += 4;
            }
            return has_heic;
        }
    }
    false
}

/// 依原本的檔名組出目標 `.jpg` 檔名（例如 `IMG_1234.HEIC` -> `IMG_1234.jpg`）。
pub fn target_jpg_file_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("photo");
    format!("{}.jpg", stem)
}

/// 若 `enabled` 為真且收到的檔案屬於 HEIC/HEIF，嘗試以 WIC 轉存為 `.jpg` 並刪除原 `.heic`。
/// - 成功：回傳 `(新 .jpg 路徑, true)`
/// - 未啟用、非 HEIC 或轉檔失敗：安全保留原檔並回傳 `(原路徑, false)`
pub fn maybe_convert_incoming_heic_to_jpg(
    path: PathBuf,
    receive_dir: &Path,
    enabled: bool,
) -> (PathBuf, bool) {
    if !enabled || !is_heic_file(&path) {
        return (path, false);
    }

    let jpg_name = target_jpg_file_name(&path);
    let jpg_path = build_unique_incoming_path(receive_dir, &jpg_name);

    match convert_image_to_jpg(&path, &jpg_path) {
        Ok(()) => {
            let valid = fs::metadata(&jpg_path).map(|m| m.len() > 0).unwrap_or(false);
            if valid {
                let _ = fs::remove_file(&path);
                return (jpg_path, true);
            }
            let _ = fs::remove_file(&jpg_path);
            (path, false)
        }
        Err(_) => {
            let _ = fs::remove_file(&jpg_path);
            (path, false)
        }
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // 執行緒已以 STA 初始化 COM，可直接使用 WIC 且退出時不重複釋放
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("初始化 COM 失敗：{:?}", hr))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// 透過 Windows WIC 將圖片解碼、修正 EXIF 方向並重新編碼為高品質 JPEG（品質 0.92）。
pub fn convert_image_to_jpg(src_path: &Path, dst_path: &Path) -> Result<(), String> {
    let _com = ComGuard::init()?;

    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("建立 WIC 工廠失敗：{}", e))?;

        let decoder = factory
            .CreateDecoderFromFilename(
                &HSTRING::from(src_path.as_os_str()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("WIC 無法解碼來源影像：{}", e))?;

        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("讀取影像主影格失敗：{}", e))?;

        // 讀取 EXIF Orientation 並依正確直橫方向旋轉，避免手機直拍轉檔後橫倒
        let mut source: IWICBitmapSource = frame
            .cast()
            .map_err(|e| format!("轉換 IWICBitmapSource 失敗：{}", e))?;
        if let Some(transform) = read_exif_orientation_transform(&frame) {
            let rotator = factory
                .CreateBitmapFlipRotator()
                .map_err(|e| format!("建立 WIC 旋轉器失敗：{}", e))?;
            rotator
                .Initialize(&source, transform)
                .map_err(|e| format!("套用 EXIF 方向旋轉失敗：{}", e))?;
            source = rotator
                .cast()
                .map_err(|e| format!("轉換旋轉後來源失敗：{}", e))?;
        }

        let (mut width, mut height) = (0u32, 0u32);
        source
            .GetSize(&mut width, &mut height)
            .map_err(|e| format!("取得影像尺寸失敗：{}", e))?;
        if width == 0 || height == 0 {
            return Err("來源影像尺寸為 0".to_string());
        }

        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("建立像素格式轉換器失敗：{}", e))?;
        converter
            .Initialize(
                &source,
                &GUID_WICPixelFormat24bppBGR,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("轉換為 24bpp BGR 失敗：{}", e))?;

        let out_stream = factory
            .CreateStream()
            .map_err(|e| format!("建立 WIC 輸出串流失敗：{}", e))?;
        out_stream
            .InitializeFromFilename(&HSTRING::from(dst_path.as_os_str()), GENERIC_WRITE.0)
            .map_err(|e| format!("開啟目標 JPG 檔案失敗：{}", e))?;

        let encoder = factory
            .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
            .map_err(|e| format!("建立 WIC JPEG 編碼器失敗：{}", e))?;
        encoder
            .Initialize(&out_stream, WICBitmapEncoderNoCache)
            .map_err(|e| format!("初始化 JPEG 編碼器失敗：{}", e))?;

        let mut frame_encode = None;
        let mut bag: Option<IPropertyBag2> = None;
        encoder
            .CreateNewFrame(&mut frame_encode, &mut bag)
            .map_err(|e| format!("建立 JPEG 輸出影格失敗：{}", e))?;
        let frame_encode =
            frame_encode.ok_or_else(|| "WIC 未回傳 JPEG 輸出影格實例".to_string())?;

        // 設定 JPEG 品質為 0.92，兼顧清晰度與檔案大小
        if let Some(ref props) = bag {
            let mut quality_name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let prop_desc = PROPBAG2 {
                pstrName: PWSTR(quality_name.as_mut_ptr()),
                ..Default::default()
            };
            let val = VARIANT::from(0.92f32);
            let _ = props.Write(1, &prop_desc, &val);
        }

        frame_encode
            .Initialize(bag.as_ref())
            .map_err(|e| format!("初始化 JPEG 影格失敗：{}", e))?;
        frame_encode
            .SetSize(width, height)
            .map_err(|e| format!("設定 JPEG 尺寸失敗：{}", e))?;
        let mut pix_fmt = GUID_WICPixelFormat24bppBGR;
        frame_encode
            .SetPixelFormat(&mut pix_fmt)
            .map_err(|e| format!("設定 JPEG 像素格式失敗：{}", e))?;
        frame_encode
            .WriteSource(&converter, std::ptr::null())
            .map_err(|e| format!("寫入 JPEG 像素資料失敗：{}", e))?;
        frame_encode
            .Commit()
            .map_err(|e| format!("提交 JPEG 影格失敗：{}", e))?;
        encoder
            .Commit()
            .map_err(|e| format!("提交 JPEG 檔案失敗：{}", e))?;
    }

    Ok(())
}

/// 讀取影像影格內的 EXIF Orientation 標籤，對應為 WIC 旋轉／翻轉參數。
unsafe fn read_exif_orientation_transform(
    frame: &IWICBitmapFrameDecode,
) -> Option<WICBitmapTransformOptions> {
    let reader = frame.GetMetadataQueryReader().ok()?;
    let queries = [
        w!("System.Photo.Orientation"),
        w!("/app1/ifd/{ushort=274}"),
        w!("/ifd/{ushort=274}"),
    ];
    for q in queries {
        let mut pv = PROPVARIANT::default();
        if reader.GetMetadataByName(q, &mut pv).is_ok() {
            let orient = PropVariantToUInt16(&pv).ok();
            let _ = PropVariantClear(&mut pv);
            if let Some(orient) = orient {
                return exif_orientation_to_wic_transform(orient);
            }
        }
    }
    None
}

/// 將標準 EXIF Orientation (1..=8) 轉為 WIC `WICBitmapTransformOptions`。
/// 注意：WIC `IWICBitmapFlipRotator` 先套用旋轉再套用翻轉。
fn exif_orientation_to_wic_transform(orient: u16) -> Option<WICBitmapTransformOptions> {
    match orient {
        2 => Some(WICBitmapTransformFlipHorizontal),
        3 => Some(WICBitmapTransformRotate180),
        4 => Some(WICBitmapTransformFlipVertical),
        5 => Some(WICBitmapTransformOptions(
            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
        )),
        6 => Some(WICBitmapTransformRotate90),
        7 => Some(WICBitmapTransformOptions(
            WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0,
        )),
        8 => Some(WICBitmapTransformRotate270),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::clipboard_media::encode_rgba_to_png;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_test_dir(tag: &str) -> PathBuf {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("veyntic_heic_test_{}_{}", tag, ts));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_heic_by_extension_and_ftyp_magic() {
        let dir = temp_test_dir("detect");
        let by_ext = dir.join("IMG_0001.HEIC");
        fs::write(&by_ext, b"dummy").unwrap();
        assert!(is_heic_file(&by_ext));

        let by_heif = dir.join("photo.heif");
        fs::write(&by_heif, b"dummy").unwrap();
        assert!(is_heic_file(&by_heif));

        let by_magic = dir.join("noext_photo");
        fs::write(&by_magic, b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00").unwrap();
        assert!(is_heic_file(&by_magic));

        let normal_jpg = dir.join("normal.jpg");
        fs::write(&normal_jpg, b"\xFF\xD8\xFF\xE0").unwrap();
        assert!(!is_heic_file(&normal_jpg));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn converts_image_to_valid_jpeg_via_wic() {
        let dir = temp_test_dir("wic_jpg");
        // 建立一張 4x4 實色 PNG 驗證 WIC 解碼 + JPEG 編碼整條管線
        let rgba = vec![220u8, 80, 40, 255].repeat(16);
        let png = encode_rgba_to_png(4, 4, &rgba);
        let src = dir.join("sample.png");
        let dst = dir.join("sample.jpg");
        fs::write(&src, &png).unwrap();

        convert_image_to_jpg(&src, &dst).expect("WIC 轉存 JPG 應成功");
        let bytes = fs::read(&dst).unwrap();
        assert!(bytes.len() > 32, "產出的 JPG 不應為空");
        assert_eq!(&bytes[0..3], &[0xFF, 0xD8, 0xFF], "應具備標準 JPEG SOI 標頭");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maybe_convert_preserves_original_on_corrupt_heic_and_cleans_partial_jpg() {
        let dir = temp_test_dir("fallback");
        let bad_heic = dir.join("broken.heic");
        fs::write(&bad_heic, b"\x00\x00\x00\x18ftypheic_corrupt").unwrap();

        let (final_path, converted) =
            maybe_convert_incoming_heic_to_jpg(bad_heic.clone(), &dir, true);
        assert!(!converted);
        assert_eq!(final_path, bad_heic);
        assert!(bad_heic.exists(), "轉檔失敗時應完整保留原檔");
        assert!(
            !dir.join("broken.jpg").exists(),
            "轉檔失敗時不應殘留損壞的 .jpg"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn maybe_convert_skips_when_disabled() {
        let dir = temp_test_dir("disabled");
        let heic = dir.join("photo.heic");
        fs::write(&heic, b"dummy").unwrap();

        let (final_path, converted) = maybe_convert_incoming_heic_to_jpg(heic.clone(), &dir, false);
        assert!(!converted);
        assert_eq!(final_path, heic);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mif1_avif_is_not_misdetected_as_heic() {
        let dir = temp_test_dir("avif_guard");
        let avif = dir.join("photo.bin");
        // ftyp box length=24, major='mif1', minor=0, compat='avif'
        let mut data = vec![0u8; 24];
        data[0..4].copy_from_slice(&24u32.to_be_bytes());
        data[4..8].copy_from_slice(b"ftyp");
        data[8..12].copy_from_slice(b"mif1");
        data[16..20].copy_from_slice(b"avif");
        fs::write(&avif, &data).unwrap();
        assert!(!is_heic_file(&avif));

        let heic_mif1 = dir.join("photo_heic.bin");
        data[16..20].copy_from_slice(b"heic");
        fs::write(&heic_mif1, &data).unwrap();
        assert!(is_heic_file(&heic_mif1));

        let _ = fs::remove_dir_all(&dir);
    }
}
