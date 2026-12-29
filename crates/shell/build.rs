//! 嵌入 Veyntic 專屬執行檔圖示（`res/veyntic.ico`）與 DPI / Common-Controls Manifest（`res/smooth.manifest`）。
//! 若建置環境具備 `rc.exe` 或 `windres.exe` 則優先透過 `winresource` 編譯完整版本資源；
//! 否則自動改用內建純 Rust PE/COFF x64 `.rsrc` 產生器（零外部工具依賴，`ld.lld` 可直接連結），
//! 確保 `Veyntic.exe` 在 Windows 開始功能表、檔案總管與系統匣永遠具備高解析度專屬圖示。

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=res");
    println!("cargo:rerun-if-changed=res/veyntic.ico");
    println!("cargo:rerun-if-changed=res/smooth.manifest");

    let mut r = winresource::WindowsResource::new();
    r.set_icon("res/veyntic.ico")
        .set_manifest_file("res/smooth.manifest")
        .set("ProductName", "Veyntic")
        .set("FileDescription", "Veyntic")
        .set("CompanyName", "Veyntic contributors (based on Smooth, GPLv3)")
        .set("OriginalFilename", "Veyntic.exe")
        .set("InternalName", "Veyntic")
        .set("LegalCopyright", "Smooth & Veyntic contributors, GPL-3.0");

    if r.compile().is_ok() {
        return;
    }

    // 系統未安裝 rc.exe / windres.exe 時，使用純 Rust 產生 Win32 x64 COFF `.rsrc` 物件檔直接連結
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
        && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
    {
        match emit_pure_rust_coff_rsrc("res/veyntic.ico", "res/smooth.manifest") {
            Ok(obj_path) => {
                // 使用 cargo:rustc-link-arg-bin 僅連結至主執行檔 smooth，不影響測試或其他目標
                println!("cargo:rustc-link-arg-bin=smooth={}", obj_path.display());
            }
            Err(e) => {
                println!("cargo:warning=fallback icon embed failed: {e}");
            }
        }
    }
}

struct IcoEntry {
    width: u8,
    height: u8,
    color_count: u8,
    reserved: u8,
    planes: u16,
    bit_count: u16,
    data: Vec<u8>,
}

fn parse_ico(bytes: &[u8]) -> Result<Vec<IcoEntry>, String> {
    if bytes.len() < 6 {
        return Err("ICO 檔案過短".into());
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    let kind = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if reserved != 0 || kind != 1 || count == 0 {
        return Err("ICO 標頭格式無效".into());
    }
    let dir_end = 6 + count * 16;
    if bytes.len() < dir_end {
        return Err("ICO 目錄區截斷".into());
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 16;
        let size = u32::from_le_bytes([bytes[off + 8], bytes[off + 9], bytes[off + 10], bytes[off + 11]]) as usize;
        let img_off = u32::from_le_bytes([bytes[off + 12], bytes[off + 13], bytes[off + 14], bytes[off + 15]]) as usize;
        if img_off + size > bytes.len() {
            return Err(format!("ICO 第 {i} 筆資料越界"));
        }
        entries.push(IcoEntry {
            width: bytes[off],
            height: bytes[off + 1],
            color_count: bytes[off + 2],
            reserved: bytes[off + 3],
            planes: u16::from_le_bytes([bytes[off + 4], bytes[off + 5]]),
            bit_count: u16::from_le_bytes([bytes[off + 6], bytes[off + 7]]),
            data: bytes[img_off..img_off + size].to_vec(),
        });
    }
    Ok(entries)
}

fn build_group_icon_dir(entries: &[IcoEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + entries.len() * 14);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (idx, e) in entries.iter().enumerate() {
        out.push(e.width);
        out.push(e.height);
        out.push(e.color_count);
        out.push(e.reserved);
        out.extend_from_slice(&e.planes.to_le_bytes());
        out.extend_from_slice(&e.bit_count.to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&((idx + 1) as u16).to_le_bytes()); // RT_ICON ID (1..=N)
    }
    out
}

fn push_rsrc_dir(buf: &mut Vec<u8>, id_entries: &[(u32, u32)]) {
    // IMAGE_RESOURCE_DIRECTORY (16 bytes)
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    buf.extend_from_slice(&0u16.to_le_bytes()); // MajorVersion
    buf.extend_from_slice(&0u16.to_le_bytes()); // MinorVersion
    buf.extend_from_slice(&0u16.to_le_bytes()); // NumberOfNamedEntries
    buf.extend_from_slice(&(id_entries.len() as u16).to_le_bytes()); // NumberOfIdEntries
    for &(id, offset_to_data) in id_entries {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&offset_to_data.to_le_bytes());
    }
}

fn align4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

/// 產生標準 Win32 x64 COFF 物件檔（僅含 `.rsrc` 區段與 `IMAGE_REL_AMD64_ADDR32NB` 重定位），
/// 內嵌 `RT_ICON` (3)、`RT_GROUP_ICON` (14) 與 `RT_MANIFEST` (24)。
fn emit_pure_rust_coff_rsrc(ico_path: &str, manifest_path: &str) -> Result<PathBuf, String> {
    let ico_bytes = fs::read(ico_path).map_err(|e| format!("讀取 {ico_path} 失敗：{e}"))?;
    let manifest_bytes = fs::read(manifest_path).map_err(|e| format!("讀取 {manifest_path} 失敗：{e}"))?;
    let icons = parse_ico(&ico_bytes)?;
    let grp_icon = build_group_icon_dir(&icons);

    // 3 個資源類型（依 PE 規格嚴格由小到大排序：RT_ICON=3, RT_GROUP_ICON=14, RT_MANIFEST=24）
    let mut type_groups: Vec<(u32, Vec<(u32, Vec<u8>)>)> = Vec::new();
    let rt_icons: Vec<(u32, Vec<u8>)> = icons
        .into_iter()
        .enumerate()
        .map(|(i, e)| ((i + 1) as u32, e.data))
        .collect();
    type_groups.push((3, rt_icons));
    type_groups.push((14, vec![(1, grp_icon)]));
    type_groups.push((24, vec![(1, manifest_bytes)]));

    let total_items: usize = type_groups.iter().map(|(_, items)| items.len()).sum();

    // 精算各層目錄在 `.rsrc` 內的偏移量
    let root_size = 16 + type_groups.len() * 8;
    let mut lvl2_offsets = Vec::with_capacity(type_groups.len());
    let mut cursor = root_size;
    for (_, items) in &type_groups {
        lvl2_offsets.push(cursor);
        cursor += 16 + items.len() * 8;
    }

    let mut lvl3_offsets = Vec::with_capacity(total_items);
    for _ in 0..total_items {
        lvl3_offsets.push(cursor);
        cursor += 16 + 8; // 每個項目對應單一語系 0x0409
    }

    let data_entries_start = cursor;
    cursor += total_items * 16; // 每個 IMAGE_RESOURCE_DATA_ENTRY 占 16 bytes
    while cursor % 4 != 0 {
        cursor += 1;
    }

    // 預先計算各 payload 的偏移位置
    let mut payload_offsets = Vec::with_capacity(total_items);
    for (_, items) in &type_groups {
        for (_, data) in items {
            while cursor % 4 != 0 {
                cursor += 1;
            }
            payload_offsets.push((cursor, data.len()));
            cursor += data.len();
        }
    }

    // 組裝 `.rsrc` 區段與重定位清單
    let mut rsrc = Vec::with_capacity(cursor + 16);
    let root_entries: Vec<(u32, u32)> = type_groups
        .iter()
        .enumerate()
        .map(|(ti, (type_id, _))| (*type_id, 0x8000_0000 | (lvl2_offsets[ti] as u32)))
        .collect();
    push_rsrc_dir(&mut rsrc, &root_entries);

    let mut item_idx = 0usize;
    for (_, items) in &type_groups {
        let mut entries = Vec::with_capacity(items.len());
        for (res_id, _) in items {
            entries.push((*res_id, 0x8000_0000 | (lvl3_offsets[item_idx] as u32)));
            item_idx += 1;
        }
        push_rsrc_dir(&mut rsrc, &entries);
    }

    for i in 0..total_items {
        let data_entry_off = (data_entries_start + i * 16) as u32;
        push_rsrc_dir(&mut rsrc, &[(0x0409, data_entry_off)]);
    }

    let mut reloc_offsets = Vec::with_capacity(total_items);
    for &(p_off, p_len) in &payload_offsets {
        reloc_offsets.push(rsrc.len() as u32); // OffsetToData 欄位需要 IMAGE_REL_AMD64_ADDR32NB 重定位
        rsrc.extend_from_slice(&(p_off as u32).to_le_bytes()); // OffsetToData（相對於 .rsrc 起點）
        rsrc.extend_from_slice(&(p_len as u32).to_le_bytes()); // Size
        rsrc.extend_from_slice(&0u32.to_le_bytes()); // CodePage
        rsrc.extend_from_slice(&0u32.to_le_bytes()); // Reserved
    }
    align4(&mut rsrc);

    for (_, items) in &type_groups {
        for (_, data) in items {
            align4(&mut rsrc);
            rsrc.extend_from_slice(data);
        }
    }
    align4(&mut rsrc);

    // 組裝標準 COFF x64 物件檔
    let header_size = 20u32 + 40u32;
    let raw_data_ptr = header_size;
    let reloc_ptr = raw_data_ptr + rsrc.len() as u32;
    let reloc_bytes_len = (reloc_offsets.len() * 10) as u32;
    let symtab_ptr = reloc_ptr + reloc_bytes_len;

    let mut obj = Vec::with_capacity((symtab_ptr + 18 + 4) as usize);
    // IMAGE_FILE_HEADER (20 bytes)
    obj.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine = AMD64
    obj.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
    obj.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    obj.extend_from_slice(&symtab_ptr.to_le_bytes()); // PointerToSymbolTable
    obj.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols = 1
    obj.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    obj.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // IMAGE_SECTION_HEADER ".rsrc" (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    obj.extend_from_slice(&(rsrc.len() as u32).to_le_bytes()); // SizeOfRawData
    obj.extend_from_slice(&raw_data_ptr.to_le_bytes()); // PointerToRawData
    obj.extend_from_slice(&reloc_ptr.to_le_bytes()); // PointerToRelocations
    obj.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    obj.extend_from_slice(&(reloc_offsets.len() as u16).to_le_bytes()); // NumberOfRelocations
    obj.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    obj.extend_from_slice(&0x4000_0040u32.to_le_bytes()); // IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ

    // .rsrc 區段資料
    obj.extend_from_slice(&rsrc);

    // Relocations (IMAGE_REL_AMD64_ADDR32NB = 3)
    for r_off in reloc_offsets {
        obj.extend_from_slice(&r_off.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // SymbolTableIndex = 0 (.rsrc)
        obj.extend_from_slice(&3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }

    // Symbol Table (1 symbol: ".rsrc", section 1, IMAGE_SYM_CLASS_STATIC = 3)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // Value
    obj.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber (1-based)
    obj.extend_from_slice(&0u16.to_le_bytes()); // Type
    obj.push(3u8); // StorageClass = IMAGE_SYM_CLASS_STATIC
    obj.push(0u8); // NumberOfAuxSymbols

    // Empty String Table (size = 4)
    obj.extend_from_slice(&4u32.to_le_bytes());

    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|e| e.to_string())?);
    let obj_path = out_dir.join("veyntic_rsrc.o");
    fs::write(&obj_path, &obj).map_err(|e| format!("寫入 COFF 資源檔失敗：{e}"))?;
    Ok(obj_path)
}
