//! Small shared helpers.
use std::path::{Path, PathBuf};

/// Find an executable on PATH. A `program` containing a separator is treated
/// as a direct path and only checked for existence + executability.
pub fn find_in_path(program: &str) -> Option<PathBuf> {
    let candidate = Path::new(program);
    if candidate.components().count() > 1 {
        return is_executable(candidate).then(|| candidate.to_owned());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(program);
        if is_executable(&full) {
            return Some(full);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file() && {
        let mode = path.metadata().map(|m| m.permissions().mode()).unwrap_or(0);
        mode & 0o111 != 0
    }
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}
