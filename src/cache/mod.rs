//! Local artifact cache: compile outputs stored by node fingerprint.
//!
//! Entries live at `<dir>/obj/<key>` where `<key>` is the node's full
//! fingerprint (command + sources + headers + toolchain version), so an
//! entry can never be stale — a hit is byte-identical to what the compiler
//! would have produced.

use std::path::{Path, PathBuf};

/// Resolve the cache directory: explicit config value (with `~` expansion)
/// wins, otherwise `$XDG_CACHE_HOME/cbuild` or `~/.cache/cbuild`.
pub fn resolve_dir(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = configured {
        let expanded = if dir == "~" || dir.starts_with("~/") {
            let home = std::env::var_os("HOME")?;
            PathBuf::from(home).join(dir.trim_start_matches('~').trim_start_matches('/'))
        } else {
            PathBuf::from(dir)
        };
        return Some(expanded);
    }
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        return Some(PathBuf::from(xdg).join("cbuild"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache").join("cbuild"))
}

/// Store a compile output under its key (atomic via temp + rename).
pub fn store(cache_dir: &Path, key: &str, artifact: &Path) -> anyhow::Result<()> {
    let entry = cache_dir.join("obj").join(key);
    if entry.exists() {
        return Ok(()); // already cached
    }
    if let Some(parent) = entry.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = entry.with_extension("tmp");
    std::fs::copy(artifact, &tmp)?;
    std::fs::rename(&tmp, &entry)?;
    Ok(())
}

/// Fetch a cached compile output into `dst_tmp` (which the caller renames).
pub fn fetch(cache_dir: &Path, key: &str, dst_tmp: &Path) -> bool {
    let entry = cache_dir.join("obj").join(key);
    if !entry.exists() {
        return false;
    }
    std::fs::copy(&entry, dst_tmp).is_ok()
}
