//! 純 Rust 本機 QR Code（ISO/IEC 18004）生成器（零外部依賴、零外連 API）
//! 支援 Byte 模式、Version 1..=10、錯誤修正等級 M（約 15% 容錯），
//! 專供 Web Drop 產生區網分享網址的布林點陣，讓 `ui-shell` 直接在主面板原生繪製。

/// QR Code 布林點陣（`true` 代表深色方塊，`false` 代表淺色背景）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    /// 邊長（模組數，例如 Version 3 為 29×29）
    pub size: usize,
    /// 列優先一維陣列，長度必為 `size * size`
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// 讀取指定 `(x, y)` 座標是否為深色方塊
    #[inline]
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size {
            self.modules[y * self.size + x]
        } else {
            false
        }
    }

    /// 以純文字區塊渲染（除錯或終端預覽用）
    pub fn to_ascii(&self) -> String {
        let mut out = String::with_capacity((self.size + 1) * self.size * 2);
        for y in 0..self.size {
            for x in 0..self.size {
                out.push_str(if self.get(x, y) { "##" } else { "  " });
            }
            out.push('\n');
        }
        out
    }
}

/// Version 1..=10（Error Correction Level M）參數表：
/// `(version, data_codewords, ec_codewords_per_block, num_blocks_g1, data_per_g1, num_blocks_g2, data_per_g2)`
const VERSION_M_SPECS: [(usize, usize, usize, usize, usize, usize, usize); 10] = [
    (1, 16, 10, 1, 16, 0, 0),
    (2, 28, 16, 1, 28, 0, 0),
    (3, 44, 26, 1, 44, 0, 0),
    (4, 64, 18, 2, 32, 0, 0),
    (5, 86, 24, 2, 43, 0, 0),
    (6, 108, 16, 4, 27, 0, 0),
    (7, 124, 18, 4, 31, 0, 0),
    (8, 154, 22, 2, 38, 2, 39),
    (9, 182, 22, 3, 36, 2, 37),
    (10, 216, 26, 4, 43, 1, 44),
];

/// Version 2..=10 的對齊圖案（Alignment Pattern）中心座標表
const ALIGNMENT_POSITIONS: [&[usize]; 10] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
];

/// Version 7..=10 的 18-bit 版本資訊位元（已含 BCH 校驗）
const VERSION_INFO_BITS: [u32; 4] = [0x07C94, 0x085BC, 0x09A99, 0x0A4D3];

/// 產生 UTF-8 字串的 QR Code 布林點陣（ECC Level M，支援最長 213 位元組）
pub fn encode_qr(text: &str) -> Result<QrMatrix, String> {
    let payload = text.as_bytes();
    let spec = select_version_m(payload.len())
        .ok_or_else(|| format!("QR Code 內容過長（{} bytes，上限 213 bytes）", payload.len()))?;
    let (version, total_data_cw, ec_per_block, g1_blocks, g1_data, g2_blocks, g2_data) = spec;

    // 1. Byte 模式位元串編碼
    let mut bits = BitBuf::new();
    bits.push(0b0100, 4); // Byte mode 指示碼
    let count_bits = if version <= 9 { 8 } else { 16 };
    bits.push(payload.len() as u32, count_bits);
    for &b in payload {
        bits.push(b as u32, 8);
    }

    let capacity_bits = total_data_cw * 8;
    let terminator = (capacity_bits - bits.len()).min(4);
    bits.push(0, terminator);
    while bits.len() % 8 != 0 {
        bits.push(0, 1);
    }

    let mut data_codewords = bits.into_bytes();
    let pad_bytes = [0xECu8, 0x11u8];
    let mut pad_idx = 0;
    while data_codewords.len() < total_data_cw {
        data_codewords.push(pad_bytes[pad_idx % 2]);
        pad_idx += 1;
    }

    // 2. 分區塊並計算 Reed-Solomon 糾錯碼
    let mut data_blocks: Vec<Vec<u8>> = Vec::with_capacity(g1_blocks + g2_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(g1_blocks + g2_blocks);
    let mut offset = 0;

    for _ in 0..g1_blocks {
        let blk = data_codewords[offset..offset + g1_data].to_vec();
        offset += g1_data;
        ec_blocks.push(rs_compute_remainder(&blk, ec_per_block));
        data_blocks.push(blk);
    }
    for _ in 0..g2_blocks {
        let blk = data_codewords[offset..offset + g2_data].to_vec();
        offset += g2_data;
        ec_blocks.push(rs_compute_remainder(&blk, ec_per_block));
        data_blocks.push(blk);
    }

    // 3. 交錯資料碼字與糾錯碼字
    let mut final_stream = Vec::with_capacity(total_data_cw + ec_per_block * data_blocks.len());
    let max_data_len = g1_data.max(g2_data);
    for i in 0..max_data_len {
        for blk in &data_blocks {
            if i < blk.len() {
                final_stream.push(blk[i]);
            }
        }
    }
    for i in 0..ec_per_block {
        for blk in &ec_blocks {
            final_stream.push(blk[i]);
        }
    }

    // 4. 建立基礎功能圖樣矩陣
    let size = version * 4 + 17;
    let mut base_modules = vec![false; size * size];
    let mut is_function = vec![false; size * size];

    place_function_patterns(version, size, &mut base_modules, &mut is_function);
    place_data_bits(size, &final_stream, &mut base_modules, &is_function);

    // 5. 評估 8 種遮罩並挑選懲罰分數最低者
    let mut best_modules = Vec::new();
    let mut best_penalty = u32::MAX;
    for mask in 0..8u8 {
        let mut candidate = base_modules.clone();
        apply_mask(size, mask, &mut candidate, &is_function);
        write_format_bits(size, 0b00, mask, &mut candidate); // ECC Level M = 00
        let penalty = evaluate_penalty(size, &candidate);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_modules = candidate;
        }
    }

    Ok(QrMatrix {
        size,
        modules: best_modules,
    })
}

fn select_version_m(byte_len: usize) -> Option<(usize, usize, usize, usize, usize, usize, usize)> {
    for spec in VERSION_M_SPECS {
        let (ver, data_cw, ..) = spec;
        let header_bits = 4 + if ver <= 9 { 8 } else { 16 };
        let needed_bits = header_bits + byte_len * 8;
        if needed_bits <= data_cw * 8 {
            return Some(spec);
        }
    }
    None
}

struct BitBuf {
    bits: Vec<bool>,
}

impl BitBuf {
    fn new() -> Self {
        Self { bits: Vec::new() }
    }

    fn len(&self) -> usize {
        self.bits.len()
    }

    fn push(&mut self, value: u32, count: usize) {
        for i in (0..count).rev() {
            self.bits.push(((value >> i) & 1) != 0);
        }
    }

    fn into_bytes(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.bits.len() / 8);
        for chunk in self.bits.chunks(8) {
            let mut b = 0u8;
            for &bit in chunk {
                b = (b << 1) | u8::from(bit);
            }
            bytes.push(b);
        }
        bytes
    }
}

/// GF(256) 乘法（本原多項式 0x11D）
fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut z = 0u8;
    for _ in 0..8 {
        if (y & 1) != 0 {
            z ^= x;
        }
        let hi = (x & 0x80) != 0;
        x <<= 1;
        if hi {
            x ^= 0x1D;
        }
        y >>= 1;
    }
    z
}

fn rs_generator_poly(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

fn rs_compute_remainder(data: &[u8], ec_len: usize) -> Vec<u8> {
    let gen = rs_generator_poly(ec_len);
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[ec_len - 1] = 0;
        for j in 0..ec_len {
            rem[j] ^= gf_mul(gen[j], factor);
        }
    }
    rem
}

#[inline]
fn set_func(size: usize, x: usize, y: usize, dark: bool, modules: &mut [bool], is_func: &mut [bool]) {
    let idx = y * size + x;
    modules[idx] = dark;
    is_func[idx] = true;
}

fn place_finder(size: usize, cx: usize, cy: usize, modules: &mut [bool], is_func: &mut [bool]) {
    for dy in -4isize..=4 {
        for dx in -4isize..=4 {
            let x = cx as isize + dx;
            let y = cy as isize + dy;
            if x < 0 || y < 0 || x >= size as isize || y >= size as isize {
                continue;
            }
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 2 && dist != 4;
            set_func(size, x as usize, y as usize, dark, modules, is_func);
        }
    }
}

fn place_alignment(size: usize, cx: usize, cy: usize, modules: &mut [bool], is_func: &mut [bool]) {
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            let x = (cx as isize + dx) as usize;
            let y = (cy as isize + dy) as usize;
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 1;
            set_func(size, x, y, dark, modules, is_func);
        }
    }
}

fn place_function_patterns(version: usize, size: usize, modules: &mut [bool], is_func: &mut [bool]) {
    // Timing patterns
    for i in 0..size {
        set_func(size, 6, i, i % 2 == 0, modules, is_func);
        set_func(size, i, 6, i % 2 == 0, modules, is_func);
    }

    // 3 個 Finder patterns
    place_finder(size, 3, 3, modules, is_func);
    place_finder(size, size - 4, 3, modules, is_func);
    place_finder(size, 3, size - 4, modules, is_func);

    // Alignment patterns
    let aligns = ALIGNMENT_POSITIONS[version - 1];
    for &ay in aligns {
        for &ax in aligns {
            let overlaps_finder = (ax == 6 && ay == 6)
                || (ax == 6 && ay == size - 7)
                || (ax == size - 7 && ay == 6);
            if !overlaps_finder {
                place_alignment(size, ax, ay, modules, is_func);
            }
        }
    }

    // 保留 Format info 區域 + 固定深色模組
    for i in 0..=8 {
        if i != 6 {
            set_func(size, 8, i, false, modules, is_func);
            set_func(size, i, 8, false, modules, is_func);
        }
    }
    for i in 0..8 {
        set_func(size, size - 1 - i, 8, false, modules, is_func);
    }
    for i in 0..7 {
        set_func(size, 8, size - 1 - i, false, modules, is_func);
    }
    set_func(size, 8, size - 8, true, modules, is_func);

    // Version 7..=10 版本資訊區
    if version >= 7 {
        let bits = VERSION_INFO_BITS[version - 7];
        for i in 0..18 {
            let dark = ((bits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_func(size, a, b, dark, modules, is_func);
            set_func(size, b, a, dark, modules, is_func);
        }
    }
}

fn place_data_bits(size: usize, data: &[u8], modules: &mut [bool], is_func: &[bool]) {
    let mut bit_idx = 0usize;
    let total_bits = data.len() * 8;
    let mut upward = true;
    let mut right = size as isize - 1;

    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for vert in 0..size {
            let y = if upward { size - 1 - vert } else { vert };
            for j in 0..2 {
                let x = (right - j) as usize;
                let idx = y * size + x;
                if !is_func[idx] {
                    let dark = if bit_idx < total_bits {
                        let byte = data[bit_idx / 8];
                        ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    modules[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn apply_mask(size: usize, mask: u8, modules: &mut [bool], is_func: &[bool]) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_func[idx] {
                continue;
            }
            let invert = match mask {
                0 => (x + y) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (x + y) % 3 == 0,
                4 => (x / 3 + y / 2) % 2 == 0,
                5 => (x * y) % 2 + (x * y) % 3 == 0,
                6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
                7 => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
                _ => false,
            };
            if invert {
                modules[idx] = !modules[idx];
            }
        }
    }
}

fn write_format_bits(size: usize, ecc_format_bits: u32, mask: u8, modules: &mut [bool]) {
    let data = (ecc_format_bits << 3) | (mask as u32);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ ((rem >> 9) * 0x537);
    }
    let bits = ((data << 10) | rem) ^ 0x5412;

    // 左上角周圍
    for i in 0..=5 {
        modules[i * size + 8] = ((bits >> i) & 1) != 0;
    }
    modules[7 * size + 8] = ((bits >> 6) & 1) != 0;
    modules[8 * size + 8] = ((bits >> 7) & 1) != 0;
    modules[8 * size + 7] = ((bits >> 8) & 1) != 0;
    for i in 9..15 {
        modules[8 * size + (14 - i)] = ((bits >> i) & 1) != 0;
    }

    // 右上角與左下角
    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = ((bits >> i) & 1) != 0;
    }
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = ((bits >> i) & 1) != 0;
    }
    modules[(size - 8) * size + 8] = true;
}

fn evaluate_penalty(size: usize, modules: &[bool]) -> u32 {
    let mut penalty = 0u32;

    // 規則 1：同色連續 5 格以上
    for y in 0..size {
        let mut run_color = modules[y * size];
        let mut run_len = 1u32;
        for x in 1..size {
            let c = modules[y * size + x];
            if c == run_color {
                run_len += 1;
                if run_len == 5 {
                    penalty += 3;
                } else if run_len > 5 {
                    penalty += 1;
                }
            } else {
                run_color = c;
                run_len = 1;
            }
        }
    }
    for x in 0..size {
        let mut run_color = modules[x];
        let mut run_len = 1u32;
        for y in 1..size {
            let c = modules[y * size + x];
            if c == run_color {
                run_len += 1;
                if run_len == 5 {
                    penalty += 3;
                } else if run_len > 5 {
                    penalty += 1;
                }
            } else {
                run_color = c;
                run_len = 1;
            }
        }
    }

    // 規則 2：2x2 同色區塊
    for y in 0..size - 1 {
        for x in 0..size - 1 {
            let c = modules[y * size + x];
            if c == modules[y * size + x + 1]
                && c == modules[(y + 1) * size + x]
                && c == modules[(y + 1) * size + x + 1]
            {
                penalty += 3;
            }
        }
    }

    // 規則 4：深色比例偏離 50%
    let dark_count = modules.iter().filter(|&&b| b).count() as i32;
    let total = (size * size) as i32;
    let k = ((dark_count * 20 - total * 10).abs() + total - 1) / total - 1;
    if k > 0 {
        penalty += (k as u32) * 10;
    }

    penalty
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_webdrop_url_with_valid_finder_patterns() {
        let url = "http://192.168.1.50:45877/?code=482913";
        let qr = encode_qr(url).expect("應成功產生 QR Code");
        // Version 3 = 29x29（38 bytes + 2 bytes header <= 44 bytes）
        assert_eq!(qr.size, 29);
        assert_eq!(qr.modules.len(), 29 * 29);

        // 驗證三個角落 Finder Pattern 中心 3x3 必為深色、外框必為深色
        let centers = [(3, 3), (qr.size - 4, 3), (3, qr.size - 4)];
        for (cx, cy) in centers {
            for dy in -1isize..=1 {
                for dx in -1isize..=1 {
                    assert!(qr.get((cx as isize + dx) as usize, (cy as isize + dy) as usize));
                }
            }
            assert!(!qr.get(cx - 2, cy));
            assert!(qr.get(cx - 3, cy));
        }
    }

    #[test]
    fn encodes_short_and_long_payloads() {
        let short_qr = encode_qr("HI").expect("短字串應成功");
        assert_eq!(short_qr.size, 21); // Version 1

        let long_text = "https://example.invalid/".repeat(6);
        let long_qr = encode_qr(&long_text).expect("長網址應自動升版成功");
        assert!(long_qr.size >= 45);
    }

    #[test]
    fn rejects_oversized_payload() {
        let too_long = "A".repeat(250);
        assert!(encode_qr(&too_long).is_err());
    }
}
