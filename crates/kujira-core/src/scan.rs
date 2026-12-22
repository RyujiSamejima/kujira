//! 改行スキャナ。チャンク単位で呼べるよう「どこまで確定したか(consumed)」を返す。
//! チャンク末尾の CR(直後が LF か未確定)、UTF-16/32 の端数バイト、JIS の途中のエスケープは
//! consumed に含めず、次の呼び出しでそこから読み直してもらう。

use crate::encoding::Encoding;
use memchr::{memchr, memchr2, memchr3};

/// 行末の種類。`None` は文書の最終行(改行なし)。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Term {
    None,
    Lf,
    CrLf,
    Cr,
}

impl Term {
    pub fn as_str(self) -> &'static str {
        match self {
            Term::None => "",
            Term::Lf => "\n",
            Term::CrLf => "\r\n",
            Term::Cr => "\r",
        }
    }
    pub(crate) fn record_byte(self) -> u8 {
        match self {
            Term::None => b'0',
            Term::Lf => b'n',
            Term::CrLf => b'R',
            Term::Cr => b'r',
        }
    }
    pub(crate) fn from_record_byte(b: u8) -> Term {
        match b {
            b'n' => Term::Lf,
            b'R' => Term::CrLf,
            b'r' => Term::Cr,
            _ => Term::None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScanKind {
    /// UTF-8 / SJIS / EUC-JP
    Byte,
    /// ISO-2022-JP(エスケープ状態を追跡)
    Jis,
    U16Le,
    U16Be,
    U32Le,
    U32Be,
    /// 追加バッファ内部形式: `[行末種別1バイト][UTF-8本文]\n`
    Record,
}

impl ScanKind {
    pub fn for_encoding(e: Encoding) -> ScanKind {
        match e {
            Encoding::Utf8 | Encoding::ShiftJis | Encoding::EucJp => ScanKind::Byte,
            Encoding::Iso2022Jp => ScanKind::Jis,
            Encoding::Utf16Le => ScanKind::U16Le,
            Encoding::Utf16Be => ScanKind::U16Be,
            Encoding::Utf32Le => ScanKind::U32Le,
            Encoding::Utf32Be => ScanKind::U32Be,
        }
    }
    pub fn unit(self) -> usize {
        match self {
            ScanKind::U16Le | ScanKind::U16Be => 2,
            ScanKind::U32Le | ScanKind::U32Be => 4,
            _ => 1,
        }
    }
    /// 単位中で 0x0A/0x0D が置かれるバイト位置
    fn lo(self) -> usize {
        match self {
            ScanKind::U16Be => 1,
            ScanKind::U32Be => 3,
            _ => 0,
        }
    }
}

/// ISO-2022-JP のエスケープ状態。添字0 = ASCII。
pub const JIS_ESC: [&[u8]; 6] = [b"\x1b(B", b"\x1b(J", b"\x1b(I", b"\x1b$@", b"\x1b$B", b"\x1b$(D"];

/// `bytes` の先頭は絶対オフセット `base`(単位境界・行の途中または行頭)。
/// 行頭(=直前の行末の直後)を見つけるたびに `on_line(行頭の絶対オフセット, その時点のJIS状態)` を呼ぶ。
/// コールバックが false を返したらそこで止める。戻り値は (確定したバイト数, 止めたか)。
pub fn scan<F: FnMut(u64, u8) -> bool>(
    kind: ScanKind,
    bytes: &[u8],
    base: u64,
    jis: &mut u8,
    eof: bool,
    mut on_line: F,
) -> (usize, bool) {
    let len = bytes.len();
    match kind {
        ScanKind::Record => {
            let mut i = 0;
            while let Some(p) = memchr(b'\n', &bytes[i..]) {
                i += p + 1;
                if !on_line(base + i as u64, 0) {
                    return (i, true);
                }
            }
            (len, false)
        }
        ScanKind::Byte => {
            let mut i = 0;
            while let Some(p) = memchr2(b'\n', b'\r', &bytes[i..]) {
                let p = i + p;
                let next = if bytes[p] == b'\n' {
                    p + 1
                } else if p + 1 < len {
                    if bytes[p + 1] == b'\n' { p + 2 } else { p + 1 }
                } else if eof {
                    p + 1
                } else {
                    return (p, false);
                };
                i = next;
                if !on_line(base + i as u64, 0) {
                    return (i, true);
                }
            }
            (len, false)
        }
        ScanKind::Jis => {
            let mut i = 0;
            while let Some(p) = memchr3(0x1b, b'\n', b'\r', &bytes[i..]) {
                let p = i + p;
                match bytes[p] {
                    0x1b => {
                        let need = if bytes.get(p + 1) == Some(&b'$') && bytes.get(p + 2) == Some(&b'(') { 4 } else { 3 };
                        if p + need > len {
                            if !eof {
                                return (p, false);
                            }
                            i = p + 1;
                            continue;
                        }
                        let seq = &bytes[p..p + need];
                        if let Some(s) = JIS_ESC.iter().position(|e| *e == seq) {
                            *jis = s as u8;
                            i = p + need;
                        } else {
                            i = p + 1;
                        }
                    }
                    c => {
                        let next = if c == b'\n' {
                            p + 1
                        } else if p + 1 < len {
                            if bytes[p + 1] == b'\n' { p + 2 } else { p + 1 }
                        } else if eof {
                            p + 1
                        } else {
                            return (p, false);
                        };
                        i = next;
                        if !on_line(base + i as u64, *jis) {
                            return (i, true);
                        }
                    }
                }
            }
            (len, false)
        }
        _ => {
            let unit = kind.unit();
            let lo = kind.lo();
            let aligned_end = if eof { len } else { len - len % unit };
            let mut i = 0;
            while let Some(p) = memchr2(b'\n', b'\r', &bytes[i..]) {
                let p = i + p;
                if p < lo || !(p - lo).is_multiple_of(unit) {
                    i = p + 1;
                    continue;
                }
                let u = p - lo;
                if u + unit > len {
                    break;
                }
                let v = unit_val(kind, &bytes[u..u + unit]);
                if v != 0x0A && v != 0x0D {
                    i = p + 1;
                    continue;
                }
                let next = if v == 0x0A {
                    u + unit
                } else if u + 2 * unit <= len {
                    if unit_val(kind, &bytes[u + unit..u + 2 * unit]) == 0x0A { u + 2 * unit } else { u + unit }
                } else if eof {
                    u + unit
                } else {
                    return (u, false);
                };
                i = next;
                if !on_line(base + i as u64, 0) {
                    return (i, true);
                }
            }
            (aligned_end.max(i), false)
        }
    }
}

#[inline]
fn unit_val(kind: ScanKind, b: &[u8]) -> u32 {
    match kind {
        ScanKind::U16Le => u16::from_le_bytes([b[0], b[1]]) as u32,
        ScanKind::U16Be => u16::from_be_bytes([b[0], b[1]]) as u32,
        ScanKind::U32Le => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        ScanKind::U32Be => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        _ => b[0] as u32,
    }
}

/// 行のバイト列(行末込み)から本文長と行末種別を得る。Record 形式は先頭1バイトが種別。
pub fn split_term(kind: ScanKind, line: &[u8]) -> (std::ops::Range<usize>, Term) {
    let n = line.len();
    if kind == ScanKind::Record {
        if n == 0 {
            return (0..0, Term::None);
        }
        let end = if line[n - 1] == b'\n' { n - 1 } else { n };
        return (1..end.max(1), Term::from_record_byte(line[0]));
    }
    let unit = kind.unit();
    let n = n - n % unit;
    let val = |i: usize| unit_val(kind, &line[i * unit..(i + 1) * unit]);
    let units = n / unit;
    if units >= 1 && val(units - 1) == 0x0A {
        if units >= 2 && val(units - 2) == 0x0D {
            return (0..n - 2 * unit, Term::CrLf);
        }
        return (0..n - unit, Term::Lf);
    }
    if units >= 1 && val(units - 1) == 0x0D {
        return (0..n - unit, Term::Cr);
    }
    (0..n, Term::None)
}
