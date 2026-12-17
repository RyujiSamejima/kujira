//! 計測用(CPU時間・RSS)。

#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    /// ユーザ+システム CPU 時間(秒)
    pub cpu_secs: f64,
    /// 最大 RSS(バイト)
    pub max_rss: u64,
}

#[cfg(unix)]
pub fn usage() -> Usage {
    // SAFETY: getrusage は out 引数に書くだけ
    let mut r: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut r) };
    let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
    #[cfg(target_os = "macos")]
    let max_rss = r.ru_maxrss as u64; // bytes
    #[cfg(not(target_os = "macos"))]
    let max_rss = r.ru_maxrss as u64 * 1024; // KiB
    Usage { cpu_secs: t(r.ru_utime) + t(r.ru_stime), max_rss }
}

#[cfg(not(unix))]
pub fn usage() -> Usage {
    Usage::default()
}

/// 現在の RSS(Linux: /proc、それ以外は None)。(全体, 匿名メモリ)
pub fn current_rss() -> Option<(u64, u64)> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let get = |k: &str| -> Option<u64> {
        let l = s.lines().find(|l| l.starts_with(k))?;
        Some(l.split_whitespace().nth(1)?.parse::<u64>().ok()? * 1024)
    };
    Some((get("VmRSS:")?, get("RssAnon:")?))
}
