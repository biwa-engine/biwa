//! FileSystem SubSystem (`sys_fs_*`)。ゲームの置き場所の下のファイルを丸ごと読み書きする (`docs/filesystem.md`)。
//!
//! wasm のスレッドで `std::fs` を使う。エンジンのスレッドには頼まない。
//! 置き場所 (`root`) はプレイヤーが起動時に決めて [`crate::VmOptions::save_dir`] で渡す。
//!
//! パスはゲームの置き場所の下の論理的な相対パスで、規則 ([`resolve`]) に合わないものは拒む。
//! 書き込みは同じディレクトリの一時ファイルに書いてから置き換える (途中で落ちても前の版が残る)。

use std::path::{Path, PathBuf};

/// 戻り値の取り決め (std の `game::runtime::fs` と同じ)。
pub(crate) const NOT_FOUND: i32 = -1;
pub(crate) const IO_ERROR: i32 = -2;
pub(crate) const INVALID_PATH: i32 = -3;

/// パスの各部分の長さの上限。
const MAX_SEGMENT: usize = 64;
/// パスの深さの上限。
const MAX_DEPTH: usize = 4;

/// ゲームの置き場所。
#[derive(Debug, Clone)]
pub(crate) struct GameFiles {
    root: Option<PathBuf>,
}

impl GameFiles {
    pub(crate) fn new(root: Option<PathBuf>) -> Self {
        Self { root }
    }

    /// 論理的なパスを、置き場所の下の実際のパスにする。`allow_root` なら `""` (置き場所そのもの) も許す。
    fn resolve(&self, path: &str, allow_root: bool) -> Result<PathBuf, i32> {
        let root = self.root.as_ref().ok_or(IO_ERROR)?;
        if path.is_empty() {
            return if allow_root { Ok(root.clone()) } else { Err(INVALID_PATH) };
        }
        let segments: Vec<&str> = path.split('/').collect();
        if segments.len() > MAX_DEPTH || !segments.iter().all(|s| valid_segment(s)) {
            return Err(INVALID_PATH);
        }
        Ok(segments.iter().fold(root.clone(), |p, s| p.join(s)))
    }

    /// ファイルを読む。
    pub(crate) fn read(&self, path: &str) -> Result<Vec<u8>, i32> {
        let file = self.resolve(path, false)?;
        match std::fs::read(&file) {
            Ok(bytes) => Ok(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(NOT_FOUND),
            // ディレクトリを読もうとした場合なども、ここに来る。
            Err(e) => {
                eprintln!("[biwa] failed to read {}: {e}", file.display());
                Err(IO_ERROR)
            }
        }
    }

    /// 丸ごと書く。一時ファイルに書いてから置き換える。
    pub(crate) fn write(&self, path: &str, data: &[u8]) -> Result<(), i32> {
        let file = self.resolve(path, false)?;
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = temp_path(&file);
            {
                use std::io::Write;
                let mut f = std::fs::File::create(&tmp)?;
                f.write_all(data)?;
                // 置き換える前に中身をディスクへ出す。置き換えの後に電源が落ちても、壊れた中身にならないように。
                f.sync_all()?;
            }
            // 同じディレクトリの中の rename は置き換えとして原子的である (Windows でも既存のファイルを置き換える)。
            std::fs::rename(&tmp, &file).inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
        })();
        result.map_err(|e| {
            eprintln!("[biwa] failed to write {}: {e}", file.display());
            IO_ERROR
        })
    }

    /// 消す。無いものを消すのは成功。
    pub(crate) fn remove(&self, path: &str) -> Result<(), i32> {
        let file = self.resolve(path, false)?;
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => {
                eprintln!("[biwa] failed to remove {}: {e}", file.display());
                Err(IO_ERROR)
            }
        }
    }

    /// 直下の名前を名前順に `\n` で区切って返す。ディレクトリは末尾に `/`。一時ファイルは含めない。
    pub(crate) fn list(&self, dir: &str) -> Result<Vec<u8>, i32> {
        let path = self.resolve(dir, true)?;
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(NOT_FOUND),
            Err(e) => {
                eprintln!("[biwa] failed to list {}: {e}", path.display());
                return Err(IO_ERROR);
            }
        };
        let mut names: Vec<String> = entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().into_string().ok()?;
                // 規則に合わない名前 (一時ファイルや、外から置かれたもの) は見せない。
                if !valid_segment(&name) {
                    return None;
                }
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                Some(if is_dir { format!("{name}/") } else { name })
            })
            .collect();
        names.sort();
        Ok(names.join("\n").into_bytes())
    }
}

/// パスの 1 つの部分として使えるか (`[A-Za-z0-9._-]` の 1〜64 文字で、`.` と `..` ではない)。
fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_SEGMENT
        && s != "."
        && s != ".."
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// 書き込みの一時ファイル。名前に `~` を含めるので、規則に合わず `list` には出ない。
fn temp_path(file: &Path) -> PathBuf {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    file.with_file_name(format!("{name}~{}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> (GameFiles, PathBuf) {
        let dir = std::env::temp_dir().join(format!("biwa-fs-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (GameFiles::new(Some(dir.clone())), dir)
    }

    #[test]
    fn writes_reads_lists_and_removes() {
        let (f, _dir) = files();
        assert_eq!(f.read("save/slot1.dat"), Err(NOT_FOUND));
        f.write("save/slot1.dat", b"hello").unwrap();
        f.write("save/slot2.dat", b"").unwrap();
        f.write("config.dat", b"x").unwrap();
        assert_eq!(f.read("save/slot1.dat").unwrap(), b"hello");
        // 置き換え
        f.write("save/slot1.dat", "こんにちは".as_bytes()).unwrap();
        assert_eq!(f.read("save/slot1.dat").unwrap(), "こんにちは".as_bytes());
        assert_eq!(f.list("").unwrap(), b"config.dat\nsave/");
        assert_eq!(f.list("save").unwrap(), b"slot1.dat\nslot2.dat");
        assert_eq!(f.list("missing"), Err(NOT_FOUND));
        f.remove("save/slot1.dat").unwrap();
        f.remove("save/slot1.dat").unwrap();
        assert_eq!(f.list("save").unwrap(), b"slot2.dat");
    }

    #[test]
    fn rejects_paths_outside_the_rules() {
        let (f, _dir) = files();
        for bad in ["", "..", "a/../b", "/abs", "a//b", "a/", "with space", "a\\b", "C:x", "é", "a/b/c/d/e", &"x".repeat(65)] {
            assert_eq!(f.write(bad, b"x"), Err(INVALID_PATH), "{bad:?}");
        }
        assert!(f.write("a/b/c/d", b"x").is_ok());
        assert!(f.write(&"x".repeat(64), b"x").is_ok());
    }

    #[test]
    fn a_failed_replacement_keeps_the_previous_version() {
        let (f, dir) = files();
        f.write("slot.dat", b"old").unwrap();
        // 置き換えの直前で落ちた状態: 一時ファイルだけが残っている。
        std::fs::write(dir.join("slot.dat~999.tmp"), b"half").unwrap();
        assert_eq!(f.read("slot.dat").unwrap(), b"old");
        assert_eq!(f.list("").unwrap(), b"slot.dat");
    }

    #[test]
    fn without_a_save_dir_everything_fails() {
        let f = GameFiles::new(None);
        assert_eq!(f.read("a"), Err(IO_ERROR));
        assert_eq!(f.write("a", b"x"), Err(IO_ERROR));
    }
}
