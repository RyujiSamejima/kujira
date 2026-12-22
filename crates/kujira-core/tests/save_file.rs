//! 保存先ファイルの扱い(パーミッション・シンボリックリンク・一時ファイル)と範囲の端。
use kujira_core::*;

#[test]
fn lines_with_huge_count() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.txt");
    std::fs::write(&p, "x\ny").unwrap();
    let d = Document::open(&p, DocOptions::default()).unwrap();
    d.wait_indexed();
    assert_eq!(d.lines(1, u64::MAX).len(), 1);
}

#[cfg(unix)]
#[test]
fn save_keeps_mode_symlink_and_neighbours() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.txt");
    let link = dir.path().join("link.txt");
    let other = dir.path().join("a.txt.kujira-tmp");
    std::fs::write(&p, "x\n").unwrap();
    std::fs::write(&other, "other").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&p, &link).unwrap();

    let mut d = Document::open(&link, DocOptions::default()).unwrap();
    d.insert(0, 0, "y").unwrap();
    d.save(&link, d.default_save_options()).unwrap();

    assert_eq!(std::fs::read(&p).unwrap(), b"yx\n");
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read(&other).unwrap(), b"other");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3, "一時ファイルが残っていない");
}
