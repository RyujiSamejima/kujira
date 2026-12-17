//! バイト列の置き場: 元ファイル(mmap)と追記専用一時ファイル(末尾キャッシュ付き)。

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Write};
use std::sync::Mutex;

/// 追記専用の一時ファイル。メモリ上には末尾 `cap` バイト程度のキャッシュのみ。
/// キャッシュが溢れたらファイルへ吐き出す。オフセットは吐き出し前後で不変。
pub struct AppendFile {
    file: File,
    flushed: u64,
    cache: Vec<u8>,
    cap: usize,
    flush_count: u64,
}

impl AppendFile {
    pub fn new_temp(cap: usize) -> io::Result<Self> {
        Ok(Self { file: temp_file()?, flushed: 0, cache: Vec::new(), cap, flush_count: 0 })
    }
    pub fn len(&self) -> u64 {
        self.flushed + self.cache.len() as u64
    }
    pub fn append(&mut self, data: &[u8]) -> io::Result<()> {
        if self.cache.len() + data.len() > self.cap {
            self.flush()?;
            if data.len() > self.cap {
                self.file.write_all(data)?;
                self.flushed += data.len() as u64;
                return Ok(());
            }
        }
        self.cache.extend_from_slice(data);
        Ok(())
    }
    pub fn flush(&mut self) -> io::Result<()> {
        if !self.cache.is_empty() {
            self.file.write_all(&self.cache)?;
            self.flushed += self.cache.len() as u64;
            self.cache.clear();
            if self.cache.capacity() > self.cap.max(4096) {
                self.cache.shrink_to(self.cap);
            }
            self.flush_count += 1;
        }
        Ok(())
    }
    pub fn read(&self, start: u64, end: u64) -> io::Result<Vec<u8>> {
        let end = end.min(self.len());
        if start >= end {
            return Ok(Vec::new());
        }
        let mut out = vec![0u8; (end - start) as usize];
        let file_end = end.min(self.flushed);
        if start < file_end {
            read_exact_at(&self.file, &mut out[..(file_end - start) as usize], start)?;
        }
        if end > self.flushed {
            let cs = start.max(self.flushed);
            let dst = (cs - start) as usize;
            out[dst..].copy_from_slice(&self.cache[(cs - self.flushed) as usize..(end - self.flushed) as usize]);
        }
        Ok(out)
    }
    pub fn flush_count(&self) -> u64 {
        self.flush_count
    }
    pub fn cache_capacity(&self) -> usize {
        self.cache.capacity()
    }
}

pub enum Store {
    Empty,
    Mmap(memmap2::Mmap),
    Append(Mutex<AppendFile>),
}

impl Store {
    pub fn len(&self) -> u64 {
        match self {
            Store::Empty => 0,
            Store::Mmap(m) => m.len() as u64,
            Store::Append(a) => a.lock().unwrap().len(),
        }
    }
    pub fn read(&self, start: u64, end: u64) -> Cow<'_, [u8]> {
        match self {
            Store::Empty => Cow::Borrowed(&[]),
            Store::Mmap(m) => {
                let end = (end as usize).min(m.len());
                let start = (start as usize).min(end);
                Cow::Borrowed(&m[start..end])
            }
            Store::Append(a) => Cow::Owned(a.lock().unwrap().read(start, end).expect("append buffer read")),
        }
    }
    /// 読み終えた範囲のページをプロセスの RSS から外す(ファイルからいつでも読み直せる)。
    pub fn release(&self, start: u64, end: u64) {
        #[cfg(unix)]
        if let Store::Mmap(m) = self {
            let page = page_size();
            let s = (start as usize).div_ceil(page) * page;
            let e = (end as usize / page) * page;
            if e > s {
                // SAFETY: 読み取り専用のファイルマッピング。DONTNEED 後のアクセスはファイルから再読込されるだけ。
                unsafe {
                    let _ = m.unchecked_advise_range(memmap2::UncheckedAdvice::DontNeed, s, e - s);
                }
            }
        }
        let _ = (start, end);
    }
}

#[cfg(unix)]
fn page_size() -> usize {
    // SAFETY: sysconf は副作用なし
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

#[cfg(unix)]
fn read_exact_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    f.read_exact_at(buf, off)
}

#[cfg(windows)]
fn read_exact_at(f: &File, mut buf: &mut [u8], mut off: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = f.seek_read(buf, off)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        off += n as u64;
    }
    Ok(())
}

/// 名前なし(Unix では作成直後に unlink)の一時ファイル。
fn temp_file() -> io::Result<File> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir();
    loop {
        let name = format!(
            "edcore-{}-{}-{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0)
        );
        let path = dir.join(name);
        match std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path) {
            Ok(f) => {
                #[cfg(unix)]
                let _ = std::fs::remove_file(&path);
                // Windows: 本来は FILE_FLAG_DELETE_ON_CLOSE を使う(未対応)
                return Ok(f);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn append_flush_read() {
        let mut a = AppendFile::new_temp(5).unwrap();
        let mut model = Vec::new();
        for i in 0..50u8 {
            let d: Vec<u8> = (0..(i % 9)).map(|x| x.wrapping_add(i)).collect();
            a.append(&d).unwrap();
            model.extend_from_slice(&d);
        }
        assert!(a.flush_count() > 0);
        for s in 0..model.len() {
            for e in s..=model.len() {
                assert_eq!(a.read(s as u64, e as u64).unwrap(), &model[s..e]);
            }
        }
    }
}
