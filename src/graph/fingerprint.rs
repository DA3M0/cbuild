//! Content hashes that decide what to rebuild: node identity keys and
//! per-node input hashes over sources, headers, and command lines.
use std::path::{Path, PathBuf};

/// Stable identity of a node: hash of program + full argument list, salted
/// with the toolchain version so an in-place compiler upgrade invalidates
/// every node it drives. Any flag change produces a new key and therefore
/// a rebuild.
pub fn key_for(program: &Path, args: &[String], salt: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(program.to_string_lossy().as_bytes());
    for arg in args {
        hasher.update(b"\0");
        hasher.update(arg.as_bytes());
    }
    hasher.update(b"\0");
    hasher.update(salt.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Current content hash of a compile node's inputs: source + every
/// discovered header. Returns `None` if any input is unreadable, which
/// forces a rebuild.
pub fn compile_input_hash(
    base: &Path,
    key: &str,
    source: &Path,
    dep_files: &[String],
) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(key.as_bytes());
    hash_file(&mut hasher, &base.join(source))?;
    for dep in dep_files {
        hash_file(&mut hasher, &base.join(dep))?;
    }
    Some(hasher.finalize().to_hex().to_string())
}

/// Content hash of an aggregate node (archive/link): its command identity
/// plus the current fingerprints of all its inputs.
pub fn aggregate_input_hash(key: &str, input_hashes: &[String]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(key.as_bytes());
    for hash in input_hashes {
        hasher.update(b"\0");
        hasher.update(hash.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn hash_file(hasher: &mut blake3::Hasher, path: &Path) -> Option<()> {
    let bytes = std::fs::read(path).ok()?;
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(&bytes);
    Some(())
}

/// Content hash of a custom command node: its command identity plus the
/// contents of every declared input file. Returns `None` if an input is
/// unreadable, which forces a rerun.
pub fn files_input_hash(
    base: &Path,
    key: &str,
    input_files: &[PathBuf],
    dep_hashes: &[String],
) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(key.as_bytes());
    for hash in dep_hashes {
        hasher.update(b"\0");
        hasher.update(hash.as_bytes());
    }
    for file in input_files {
        hash_file(&mut hasher, &base.join(file))?;
    }
    Some(hasher.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolchain_salt_changes_keys() {
        let program = Path::new("/usr/bin/c++");
        let args = vec!["-c".to_owned(), "a.cpp".to_owned()];
        assert_ne!(
            key_for(program, &args, "16.2.1"),
            key_for(program, &args, "16.3.0"),
            "compiler upgrade must produce new keys"
        );
        assert_eq!(key_for(program, &args, "x"), key_for(program, &args, "x"));
        // custom nodes are unsalted
        assert_eq!(
            key_for(program, &args, ""),
            key_for(program, &args, "")
        );
    }
}
