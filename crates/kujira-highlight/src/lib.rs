//! 行状態型ハイライト(枠)。syntect と同じく「行頭の状態 + 行テキスト → スパン列 + 行末の状態」。
//!
//! 巨大ファイル向けに、状態は全行ではなく `every` 行ごとのチェックポイントだけ持つ
//! (コアの疎な行インデックスと同じ考え方)。表示窓の手前のチェックポイントから
//! 窓の先頭まで空回しして状態を作る。
//!
//! 未実装: syntect 実装(feature で追加予定)、編集時のチェックポイント無効化の最適化
//! (いまは編集行以降を捨てる)。

pub trait Highlighter {
    type State: Clone + PartialEq;
    fn initial(&self) -> Self::State;
    fn line(&self, state: &mut Self::State, text: &str, out: &mut Vec<Span>);
}

/// 行内 UTF-8 バイト範囲 + 種別。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: &'static str,
}

/// k 行ごとの行頭状態キャッシュ。
pub struct Checkpoints<S> {
    every: u64,
    states: Vec<S>, // states[i] = 行 i*every の行頭状態
}

impl<S: Clone + PartialEq> Checkpoints<S> {
    pub fn new(every: u64, initial: S) -> Self {
        Self { every: every.max(1), states: vec![initial] }
    }

    /// 行 `line` 以降が変わったので、それより後のチェックポイントを捨てる。
    pub fn invalidate_from(&mut self, line: u64) {
        let keep = (line / self.every + 1) as usize;
        self.states.truncate(keep.max(1));
    }

    /// 行 [first, first+n) のスパンを返す。`get_line(i)` は文書の行テキスト。
    pub fn highlight<H, F>(&mut self, h: &H, first: u64, n: u64, mut get_line: F) -> Vec<Vec<Span>>
    where
        H: Highlighter<State = S>,
        F: FnMut(u64) -> Option<String>,
    {
        let ci = ((first / self.every) as usize).min(self.states.len() - 1);
        let mut st = self.states[ci].clone();
        let mut line = ci as u64 * self.every;
        let mut tmp = Vec::new();
        let mut out = Vec::new();
        while line < first + n {
            if line % self.every == 0 {
                let k = (line / self.every) as usize;
                if k == self.states.len() {
                    self.states.push(st.clone());
                }
            }
            let Some(text) = get_line(line) else { break };
            tmp.clear();
            h.line(&mut st, &text, &mut tmp);
            if line >= first {
                out.push(tmp.clone());
            }
            line += 1;
        }
        out
    }
}

/// 何も色付けしない実装(枠の確認用)。
pub struct Plain;
impl Highlighter for Plain {
    type State = ();
    fn initial(&self) {}
    fn line(&self, _: &mut (), _: &str, _: &mut Vec<Span>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// /* */ コメントだけを追う最小ハイライタ(状態 = コメント中か)
    struct Comments;
    impl Highlighter for Comments {
        type State = bool;
        fn initial(&self) -> bool {
            false
        }
        fn line(&self, inside: &mut bool, t: &str, out: &mut Vec<Span>) {
            let mut i = 0;
            while i < t.len() {
                if *inside {
                    let end = t[i..].find("*/").map(|p| i + p + 2);
                    out.push(Span { start: i, end: end.unwrap_or(t.len()), kind: "comment" });
                    match end {
                        Some(e) => {
                            *inside = false;
                            i = e
                        }
                        None => return,
                    }
                } else {
                    match t[i..].find("/*") {
                        Some(p) => {
                            i += p;
                            *inside = true
                        }
                        None => return,
                    }
                }
            }
        }
    }

    #[test]
    fn state_carries_across_checkpoints() {
        let lines = ["a", "/* x", "y", "z */ b", "c"];
        let get = |i: u64| lines.get(i as usize).map(|s| s.to_string());
        let mut cp = Checkpoints::new(2, false);
        let full = cp.highlight(&Comments, 0, 5, get);
        // 窓だけ(行2〜3)を後から取っても同じ結果
        let mut cp2 = Checkpoints::new(2, false);
        let win = cp2.highlight(&Comments, 2, 2, get);
        assert_eq!(&full[2..4], &win[..]);
        assert_eq!(win[0], vec![Span { start: 0, end: 1, kind: "comment" }]);
        cp.invalidate_from(1);
        assert_eq!(cp.highlight(&Comments, 4, 1, get), vec![vec![]]);
    }
}
