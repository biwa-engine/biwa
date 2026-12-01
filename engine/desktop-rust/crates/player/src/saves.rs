//! ゲームのファイル (`sys_fs_*`) の置き場所を決める (`docs/filesystem.md`)。
//!
//! 順に試し、最初に使えたところにする。決めたらログに出す。
//!
//! 1. `--save-dir` (`biwa dev` が `<project>/.biwa_build/saves` を渡す)
//! 2. 実行ファイルの隣の `saves/`。macOS の `.app` では `<title>.app` の横の `<title>.app.saves/`
//!    (bundle の中に書くと署名が壊れるため、中には書かない)。そのディレクトリに書けるときだけ
//! 3. プラットフォームの慣習の場所の下の `<ゲームの id>/`
//!    (Windows: `%APPDATA%`、macOS: `~/Library/Application Support`、Linux: `$XDG_DATA_HOME` か `~/.local/share`)
//!
//! ディレクトリは実際に書くときに作る (起動しただけでは作らない)。

use std::path::{Path, PathBuf};

/// 置き場所を決める。どこも使えなければ `None` (ファイルの syscall はすべて失敗する)。
pub fn resolve(game_id: &str, explicit: Option<&Path>) -> Option<PathBuf> {
    let chosen = explicit
        .map(Path::to_path_buf)
        .or_else(portable_dir)
        .or_else(|| platform_dir().map(|dir| dir.join(sanitize(game_id))));
    match &chosen {
        Some(dir) => eprintln!("[biwa] game files are stored in {}", dir.display()),
        None => eprintln!("[biwa] warning: no place to store game files was found; saving will fail"),
    }
    chosen
}

/// 実行ファイルの隣 (`saves/`、macOS の `.app` では `<title>.app.saves/`)。書けるときだけ。
fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = portable_candidate(&exe)?;
    if dir.is_dir() || writable(dir.parent()?) {
        Some(dir)
    } else {
        None
    }
}

/// 実行ファイルの場所から、隣の置き場所の候補を作る。
fn portable_candidate(exe: &Path) -> Option<PathBuf> {
    // `<title>.app/Contents/MacOS/<exe>` なら `<title>.app` の横。
    let bundle = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app") && p.join("Contents").is_dir());
    match bundle {
        Some(app) => {
            let name = app.file_name()?.to_string_lossy().into_owned();
            Some(app.parent()?.join(format!("{name}.saves")))
        }
        None => Some(exe.parent()?.join("saves")),
    }
}

/// `dir` にファイルを作れるか (試しに作って消す)。
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".biwa-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// プラットフォームの慣習の場所。
fn platform_dir() -> Option<PathBuf> {
    let env = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|home| home.join("Library").join("Application Support"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|home| home.join(".local").join("share")))
    }
}

/// ゲームの id をディレクトリの名前に使える形にする (`[A-Za-z0-9._-]` 以外は `_`)。
fn sanitize(id: &str) -> String {
    let name: String =
        id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    if name.is_empty() || name == "." || name == ".." { "biwa-game".into() } else { name }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portable_place_is_next_to_the_executable_or_the_app_bundle() {
        let tmp = std::env::temp_dir().join(format!("biwa-saves-test-{}", std::process::id()));
        let app = tmp.join("My Game.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        assert_eq!(portable_candidate(&app.join("Contents/MacOS/player")), Some(tmp.join("My Game.app.saves")));
        assert_eq!(portable_candidate(&tmp.join("bin/player")), Some(tmp.join("bin/saves")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn the_game_id_becomes_a_safe_directory_name() {
        assert_eq!(sanitize("example"), "example");
        assert_eq!(sanitize("my game/1"), "my_game_1");
        assert_eq!(sanitize(".."), "biwa-game");
    }
}
