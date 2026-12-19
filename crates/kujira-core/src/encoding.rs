//! エンコーディングの種類と判定。

use encoding_rs::{EUC_JP, ISO_2022_JP, SHIFT_JIS, UTF_16BE, UTF_16LE};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Utf32Le,
    Utf32Be,
    ShiftJis,
    EucJp,
    Iso2022Jp,
}

/// 改行判定の3分類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitClass {
    /// UTF-8 / SJIS / EUC-JP / ISO-2022-JP(1バイト単位で 0x0D/0x0A を探せる)
    One,
    Two,
    Four,
}

impl Encoding {
    pub const ALL: [Encoding; 8] = [
        Encoding::Utf8,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Utf32Le,
        Encoding::Utf32Be,
        Encoding::ShiftJis,
        Encoding::EucJp,
        Encoding::Iso2022Jp,
    ];
    pub fn class(self) -> UnitClass {
        match self {
            Encoding::Utf16Le | Encoding::Utf16Be => UnitClass::Two,
            Encoding::Utf32Le | Encoding::Utf32Be => UnitClass::Four,
            _ => UnitClass::One,
        }
    }
    pub fn unit(self) -> usize {
        match self.class() {
            UnitClass::One => 1,
            UnitClass::Two => 2,
            UnitClass::Four => 4,
        }
    }
    pub fn bom(self) -> &'static [u8] {
        match self {
            Encoding::Utf8 => b"\xEF\xBB\xBF",
            Encoding::Utf16Le => b"\xFF\xFE",
            Encoding::Utf16Be => b"\xFE\xFF",
            Encoding::Utf32Le => b"\xFF\xFE\x00\x00",
            Encoding::Utf32Be => b"\x00\x00\xFE\xFF",
            _ => b"",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Utf16Le => "utf-16le",
            Encoding::Utf16Be => "utf-16be",
            Encoding::Utf32Le => "utf-32le",
            Encoding::Utf32Be => "utf-32be",
            Encoding::ShiftJis => "shift_jis",
            Encoding::EucJp => "euc-jp",
            Encoding::Iso2022Jp => "iso-2022-jp",
        }
    }
    pub fn from_name(s: &str) -> Option<Encoding> {
        let s = s.to_ascii_lowercase().replace('_', "-");
        Some(match s.as_str() {
            "utf-8" | "utf8" => Encoding::Utf8,
            "utf-16le" | "utf16le" | "utf-16" => Encoding::Utf16Le,
            "utf-16be" | "utf16be" => Encoding::Utf16Be,
            "utf-32le" | "utf32le" | "utf-32" => Encoding::Utf32Le,
            "utf-32be" | "utf32be" => Encoding::Utf32Be,
            "shift-jis" | "sjis" | "cp932" | "windows-31j" => Encoding::ShiftJis,
            "euc-jp" | "eucjp" => Encoding::EucJp,
            "iso-2022-jp" | "jis" => Encoding::Iso2022Jp,
            _ => return None,
        })
    }
    pub(crate) fn rs(self) -> Option<&'static encoding_rs::Encoding> {
        match self {
            Encoding::Utf8 => Some(encoding_rs::UTF_8),
            Encoding::Utf16Le => Some(UTF_16LE),
            Encoding::Utf16Be => Some(UTF_16BE),
            Encoding::ShiftJis => Some(SHIFT_JIS),
            Encoding::EucJp => Some(EUC_JP),
            Encoding::Iso2022Jp => Some(ISO_2022_JP),
            Encoding::Utf32Le | Encoding::Utf32Be => None,
        }
    }
}

/// BOM を見る。(エンコーディング, BOM長)
pub fn sniff_bom(b: &[u8]) -> Option<(Encoding, usize)> {
    if b.starts_with(b"\xEF\xBB\xBF") {
        Some((Encoding::Utf8, 3))
    } else if b.starts_with(b"\xFF\xFE\x00\x00") {
        Some((Encoding::Utf32Le, 4))
    } else if b.starts_with(b"\x00\x00\xFE\xFF") {
        Some((Encoding::Utf32Be, 4))
    } else if b.starts_with(b"\xFF\xFE") {
        Some((Encoding::Utf16Le, 2))
    } else if b.starts_with(b"\xFE\xFF") {
        Some((Encoding::Utf16Be, 2))
    } else {
        None
    }
}

/// 先頭サンプルからエンコーディングを推定する(ヒューリスティック)。(エンコーディング, BOM長)
pub fn detect(sample: &[u8]) -> (Encoding, usize) {
    if let Some(r) = sniff_bom(sample) {
        return r;
    }
    if sample.is_empty() {
        return (Encoding::Utf8, 0);
    }
    // BOM なし UTF-16/32: 0x00 の位置の偏りを見る(通常のテキストに 0x00 は現れない前提)
    let mut zeros = [0usize; 4];
    for (i, &b) in sample.iter().enumerate() {
        if b == 0 {
            zeros[i % 4] += 1;
        }
    }
    let total: usize = zeros.iter().sum();
    let n4 = sample.len() / 4;
    if total > 0 && n4 > 0 {
        // UTF-32: BMP の文字は上位2バイトが 0
        let hi = (n4 * 9).div_ceil(10);
        if zeros[2] >= hi && zeros[3] >= hi {
            return (Encoding::Utf32Le, 0);
        }
        if zeros[0] >= hi && zeros[1] >= hi {
            return (Encoding::Utf32Be, 0);
        }
    }
    if total > 0 {
        // UTF-16: ASCII(改行・空白など)の上位バイト 0 が片側の位置にだけ現れる
        let even = zeros[0] + zeros[2];
        let odd = zeros[1] + zeros[3];
        if even <= total / 20 {
            return (Encoding::Utf16Le, 0);
        }
        if odd <= total / 20 {
            return (Encoding::Utf16Be, 0);
        }
    }
    if sample.iter().all(|&b| b < 0x80) {
        if memchr::memmem::find(sample, b"\x1b$").is_some()
            || memchr::memmem::find(sample, b"\x1b(").is_some()
        {
            return (Encoding::Iso2022Jp, 0);
        }
        return (Encoding::Utf8, 0);
    }
    match std::str::from_utf8(sample) {
        Ok(_) => return (Encoding::Utf8, 0),
        // サンプル末尾で文字が切れているだけなら UTF-8
        Err(e) if e.error_len().is_none() => return (Encoding::Utf8, 0),
        Err(_) => {}
    }
    let sjis = count_malformed(SHIFT_JIS, sample);
    let euc = count_malformed(EUC_JP, sample);
    if euc < sjis {
        (Encoding::EucJp, 0)
    } else {
        (Encoding::ShiftJis, 0)
    }
}

fn count_malformed(enc: &'static encoding_rs::Encoding, b: &[u8]) -> usize {
    use encoding_rs::DecoderResult;
    let mut d = enc.new_decoder_without_bom_handling();
    let mut out = String::with_capacity(b.len() * 3 + 16);
    let mut src = b;
    let mut bad = 0;
    loop {
        let (r, read) = d.decode_to_string_without_replacement(src, &mut out, false);
        src = &src[read..];
        match r {
            DecoderResult::InputEmpty => break,
            DecoderResult::OutputFull => out.reserve(src.len() * 3 + 16),
            DecoderResult::Malformed(_, _) => bad += 1,
        }
    }
    bad
}
