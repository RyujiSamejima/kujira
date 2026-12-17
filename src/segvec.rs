//! 固定長の塊を並べた配列(SegmentedArray 的)。伸長時に全体の再確保・コピーが起きない。

pub struct SegVec<T> {
    segs: Vec<Vec<T>>,
    seg: usize,
    len: usize,
}

impl<T: Copy> SegVec<T> {
    pub fn new(seg: usize) -> Self {
        assert!(seg > 0);
        Self { segs: Vec::new(), seg, len: 0 }
    }
    #[inline]
    pub fn push(&mut self, v: T) {
        if self.len.is_multiple_of(self.seg) {
            self.segs.push(Vec::with_capacity(self.seg));
        }
        self.segs.last_mut().unwrap().push(v);
        self.len += 1;
    }
    #[inline]
    pub fn get(&self, i: usize) -> Option<T> {
        if i >= self.len {
            None
        } else {
            Some(self.segs[i / self.seg][i % self.seg])
        }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// 確保済み容量(バイト)。
    pub fn heap_bytes(&self) -> usize {
        self.segs.iter().map(|s| s.capacity()).sum::<usize>() * std::mem::size_of::<T>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_segments() {
        for seg in 1..5 {
            let mut v = SegVec::new(seg);
            for i in 0..20u64 {
                v.push(i * 3);
            }
            for i in 0..20 {
                assert_eq!(v.get(i), Some(i as u64 * 3));
            }
            assert_eq!(v.get(20), None);
        }
    }
}
