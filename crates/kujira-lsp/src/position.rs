//! 列位置の変換。kujira-core の列は「行内 UTF-8 バイト位置」。
//! LSP は既定 UTF-16、3.17 以降は initialize で utf-8 を交渉できる。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionEncoding {
    Utf8,
    Utf16,
    Utf32,
}

impl PositionEncoding {
    pub fn from_lsp(s: &str) -> Option<Self> {
        match s {
            "utf-8" => Some(Self::Utf8),
            "utf-16" => Some(Self::Utf16),
            "utf-32" => Some(Self::Utf32),
            _ => None,
        }
    }
    pub fn as_lsp(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
            Self::Utf32 => "utf-32",
        }
    }
    /// UTF-8 バイト位置 → この符号化での列。
    pub fn from_utf8(self, line: &str, byte: usize) -> usize {
        let byte = byte.min(line.len());
        match self {
            Self::Utf8 => byte,
            Self::Utf16 => utf8_to_utf16(line, byte),
            Self::Utf32 => line[..floor_boundary(line, byte)].chars().count(),
        }
    }
    /// この符号化での列 → UTF-8 バイト位置(文字の途中なら手前の境界、範囲外なら行末)。
    pub fn to_utf8(self, line: &str, col: usize) -> usize {
        match self {
            Self::Utf8 => floor_boundary(line, col.min(line.len())),
            Self::Utf16 => utf16_to_utf8(line, col),
            Self::Utf32 => line.char_indices().nth(col).map_or(line.len(), |(i, _)| i),
        }
    }
}

fn floor_boundary(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn utf8_to_utf16(line: &str, byte: usize) -> usize {
    line[..floor_boundary(line, byte.min(line.len()))].chars().map(char::len_utf16).sum()
}

pub fn utf16_to_utf8(line: &str, col: usize) -> usize {
    let mut u = 0;
    for (i, c) in line.char_indices() {
        if u >= col {
            return i;
        }
        u += c.len_utf16();
        if u > col {
            // サロゲートペアの途中 → その文字の頭
            return i;
        }
    }
    line.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        let s = "aあ😀b"; // bytes: 1,3,4,1  utf16: 1,1,2,1
        assert_eq!(utf8_to_utf16(s, 0), 0);
        assert_eq!(utf8_to_utf16(s, 1), 1);
        assert_eq!(utf8_to_utf16(s, 4), 2);
        assert_eq!(utf8_to_utf16(s, 8), 4);
        assert_eq!(utf8_to_utf16(s, 9), 5);
        assert_eq!(utf16_to_utf8(s, 2), 4);
        assert_eq!(utf16_to_utf8(s, 3), 4); // サロゲート途中
        assert_eq!(utf16_to_utf8(s, 4), 8);
        assert_eq!(utf16_to_utf8(s, 99), 9);
        let e = PositionEncoding::Utf32;
        assert_eq!(e.from_utf8(s, 8), 3);
        assert_eq!(e.to_utf8(s, 3), 8);
    }
}
