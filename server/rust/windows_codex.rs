//! Resolve the desktop CLI for the Windows-managed worker without running it.
use std::{env, fs, path::{Path, PathBuf}};

fn desktop_cli(bin: &Path) -> Option<PathBuf> {
    if !bin.is_absolute() {
        return None;
    }
    // Codex Desktop stages multiple hashed tool directories (including rg).
    // Ignore incomplete updates and prefer the most recently installed CLI.
    fs::read_dir(bin).ok()?.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let hash = name.to_str()?;
        if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            || !entry.file_type().ok()?.is_dir() {
            return None;
        }
        let path = entry.path().join("codex.exe");
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        Some((meta.modified().ok()?, path))
    }).max().map(|(_, path)| path)
}

fn main() {
    let Some(local) = env::var_os("LOCALAPPDATA") else { return };
    if let Some(cli) = desktop_cli(&PathBuf::from(local).join("OpenAI/Codex/bin")) {
        println!("{}", cli.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_relative_roots() {
        assert_eq!(desktop_cli(Path::new(".")), None);
    }

    #[test]
    fn discovers_only_complete_cli_and_tracks_updates() {
        let root = env::temp_dir().join(format!("folio cli {}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in ["not-a-tool", "0000000000000001", "0000000000000002"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(root.join("not-a-tool/codex.exe"), b"ignored").unwrap();
        let old = root.join("0000000000000001/codex.exe");
        let new = root.join("0000000000000002/codex.exe");
        fs::write(&new, []).unwrap();
        assert_eq!(desktop_cli(&root), None);
        fs::write(&old, b"old").unwrap();
        assert_eq!(desktop_cli(&root), Some(old));
        fs::write(&new, b"new").unwrap();
        assert_eq!(desktop_cli(&root), Some(new));
        fs::remove_dir_all(root).unwrap();
    }
}
