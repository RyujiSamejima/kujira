//! デコード/エンコード(encoding_rs + UTF-16/32 は自前)と改行変換。

use crate::encoding::Encoding;
use crate::scan::{Term, JIS_ESC};
use encoding_rs::{CoderResult, EncoderResult};

pub struct TextDecoder {
    inner: Dec,
}

enum Dec {
    Rs(encoding_rs::Decoder),
    U32 { be: bool, carry: Vec<u8> },
}

impl TextDecoder {
    /// `jis_state` は ISO-2022-JP のときの開始状態(行の途中から読むため)。
    pub fn new(enc: Encoding, jis_state: u8) -> Self {
        let inner = match enc.rs() {
            Some(e) => Dec::Rs(e.new_decoder_without_bom_handling()),
            None => Dec::U32 { be: enc == Encoding::Utf32Be, carry: Vec::new() },
        };
        let mut d = TextDecoder { inner };
        if enc == Encoding::Iso2022Jp && jis_state != 0 {
            let mut s = String::new();
            d.decode(JIS_ESC[jis_state as usize], &mut s, false);
        }
        d
    }
    pub fn decode(&mut self, mut src: &[u8], out: &mut String, last: bool) {
        match &mut self.inner {
            Dec::Rs(d) => loop {
                if let Some(n) = d.max_utf8_buffer_length(src.len()) {
                    out.reserve(n);
                }
                let (r, read, _) = d.decode_to_string(src, out, last);
                src = &src[read..];
                if r == CoderResult::InputEmpty {
                    break;
                }
                out.reserve(src.len() * 3 + 16);
            },
            Dec::U32 { be, carry } => {
                let mut push = |b: [u8; 4]| {
                    let v = if *be { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
                    out.push(char::from_u32(v).unwrap_or('\u{FFFD}'));
                };
                if !carry.is_empty() {
                    while carry.len() < 4 && !src.is_empty() {
                        carry.push(src[0]);
                        src = &src[1..];
                    }
                    if carry.len() == 4 {
                        push([carry[0], carry[1], carry[2], carry[3]]);
                        carry.clear();
                    }
                }
                let mut it = src.chunks_exact(4);
                for c in &mut it {
                    push([c[0], c[1], c[2], c[3]]);
                }
                carry.extend_from_slice(it.remainder());
                if last && !carry.is_empty() {
                    out.push('\u{FFFD}');
                    carry.clear();
                }
            }
        }
    }
}

pub fn decode_all(enc: Encoding, jis_state: u8, b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len());
    TextDecoder::new(enc, jis_state).decode(b, &mut s, true);
    s
}

/// 文字列→指定エンコーディング。表現できない文字は '?' にして数を数える。
pub struct TextEncoder {
    enc: Encoding,
    pub unmappable: u64,
}

impl TextEncoder {
    pub fn new(enc: Encoding) -> Self {
        Self { enc, unmappable: 0 }
    }
    /// 1区切り分をエンコードする。ISO-2022-JP では区切りの最後で ASCII 状態に戻す。
    pub fn encode(&mut self, s: &str, out: &mut Vec<u8>) {
        match self.enc {
            Encoding::Utf8 => out.extend_from_slice(s.as_bytes()),
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let be = self.enc == Encoding::Utf16Be;
                out.reserve(s.len() * 2);
                for u in s.encode_utf16() {
                    out.extend_from_slice(&if be { u.to_be_bytes() } else { u.to_le_bytes() });
                }
            }
            Encoding::Utf32Le | Encoding::Utf32Be => {
                let be = self.enc == Encoding::Utf32Be;
                out.reserve(s.len() * 4);
                for c in s.chars() {
                    let v = c as u32;
                    out.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
                }
            }
            e => {
                let mut enc = e.rs().unwrap().new_encoder();
                let mut src = s;
                out.reserve(s.len() + 16);
                loop {
                    let (r, read) = enc.encode_from_utf8_to_vec_without_replacement(src, out, true);
                    src = &src[read..];
                    match r {
                        EncoderResult::InputEmpty => break,
                        EncoderResult::OutputFull => out.reserve(src.len() * 2 + 16),
                        EncoderResult::Unmappable(_) => {
                            self.unmappable += 1;
                            out.reserve(8);
                            let _ = enc.encode_from_utf8_to_vec_without_replacement("?", out, false);
                        }
                    }
                }
            }
        }
    }
}

/// 改行の統一。`target == None` はそのまま。チャンク末尾の CR は次のチャンクまで保留する。
pub struct NewlineConv {
    target: Option<Term>,
    pending_cr: bool,
}

impl NewlineConv {
    pub fn new(target: Option<Term>) -> Self {
        Self { target, pending_cr: false }
    }
    pub fn push(&mut self, s: &str, out: &mut String) {
        let Some(t) = self.target else {
            out.push_str(s);
            return;
        };
        let t = t.as_str();
        let b = s.as_bytes();
        let mut i = 0;
        if self.pending_cr {
            self.pending_cr = false;
            out.push_str(t);
            if b.first() == Some(&b'\n') {
                i = 1;
            }
        }
        let mut start = i;
        while let Some(p) = memchr::memchr2(b'\r', b'\n', &b[i..]) {
            let p = i + p;
            out.push_str(&s[start..p]);
            if b[p] == b'\r' {
                if p + 1 == b.len() {
                    self.pending_cr = true;
                    return;
                }
                out.push_str(t);
                i = if b[p + 1] == b'\n' { p + 2 } else { p + 1 };
            } else {
                out.push_str(t);
                i = p + 1;
            }
            start = i;
        }
        out.push_str(&s[start..]);
    }
    pub fn finish(&mut self, out: &mut String) {
        if self.pending_cr {
            self.pending_cr = false;
            out.push_str(self.target.unwrap().as_str());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn newline_conv_chunks() {
        let src = "a\r\nb\rc\n\r\r\nd\r";
        for split in 0..=src.len() {
            let mut c = NewlineConv::new(Some(Term::Lf));
            let mut out = String::new();
            c.push(&src[..split], &mut out);
            c.push(&src[split..], &mut out);
            c.finish(&mut out);
            assert_eq!(out, "a\nb\nc\n\n\nd\n", "split={split}");
        }
    }
    #[test]
    fn roundtrip_encodings() {
        let s = "abcあいう漢字\r\nカタカナ\n";
        for e in Encoding::ALL {
            let mut enc = TextEncoder::new(e);
            let mut b = Vec::new();
            enc.encode(s, &mut b);
            assert_eq!(enc.unmappable, 0, "{e:?}");
            assert_eq!(decode_all(e, 0, &b), s, "{e:?}");
        }
    }
}
