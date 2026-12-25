//! 1 行分の表示テキスト。タブを空白へ展開し、元のバイト位置との対応を持つ。

/// 1 行で描画する上限(バイト)。改行のない巨大行を丸ごと整形しないため。
pub const MAX_ROW_BYTES: usize = 8192;
const TAB: usize = 4;

#[derive(Default, Clone, Debug)]
pub struct Row {
    pub text: String,
    /// (元のバイト位置, 表示側のバイト位置, 展開後の幅)
    tabs: Vec<(usize, usize, usize)>,
    /// 表示した元のバイト数(上限で切ったら行の長さより短い)
    shown: usize,
}

impl Row {
    pub fn new(src: &str) -> Row {
        let mut end = src.len().min(MAX_ROW_BYTES);
        while !src.is_char_boundary(end) {
            end -= 1;
        }
        let mut r = Row { shown: end, ..Default::default() };
        let mut col = 0;
        for (i, c) in src[..end].char_indices() {
            match c {
                '\t' => {
                    let w = TAB - col % TAB;
                    r.tabs.push((i, r.text.len(), w));
                    r.text.extend(std::iter::repeat_n(' ', w));
                    col += w;
                }
                _ => {
                    r.text.push(c);
                    col += if c.is_ascii() { 1 } else { 2 };
                }
            }
        }
        if end < src.len() {
            r.text.push_str(" …(長い行のため以降は非表示)");
        }
        r
    }

    /// 元のバイト位置 → 表示側
    pub fn to_disp(&self, src: usize) -> usize {
        let i = self.tabs.partition_point(|t| t.0 < src);
        let d = match i.checked_sub(1).map(|i| self.tabs[i]) {
            Some((s, d, w)) => d + w + (src - s - 1),
            None => src,
        };
        d.min(self.text.len())
    }

    /// 表示側 → 元のバイト位置(タブの途中は近い側)
    pub fn to_src(&self, disp: usize) -> usize {
        let i = self.tabs.partition_point(|t| t.1 < disp);
        let s = match i.checked_sub(1).map(|i| self.tabs[i]) {
            Some((s, d, w)) if disp >= d + w => s + 1 + (disp - d - w),
            Some((s, d, w)) => s + usize::from((disp - d) * 2 >= w),
            None => disp,
        };
        s.min(self.shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_and_limit() {
        let r = Row::new("a\tあ\tb");
        assert_eq!(r.text, "a   あ  b");
        for (s, d) in [(0, 0), (1, 1), (2, 4), (5, 7), (6, 9), (7, 10)] {
            assert_eq!(r.to_disp(s), d);
            assert_eq!(r.to_src(d), s);
        }
        assert_eq!(r.to_src(2), 1);
        assert_eq!(r.to_src(3), 2);
        let r = Row::new(&"あ".repeat(MAX_ROW_BYTES));
        assert!(r.text.len() < MAX_ROW_BYTES + 100);
        assert_eq!(r.to_disp(MAX_ROW_BYTES * 3), r.text.len());
        // 省略表示の上をクリックしても文字の途中を指さない
        assert_eq!(r.to_src(r.text.len()), MAX_ROW_BYTES / 3 * 3);
    }
}
