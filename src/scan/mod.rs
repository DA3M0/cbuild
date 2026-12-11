//! Compiler-driven header dependency discovery (`.d` file parsing).
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Parse a GCC/Clang `.d` dependency file into its prerequisite paths.
///
/// Handles line continuations and multiple output targets; only the
/// prerequisites are returned, in file order, deduplicated.
pub fn parse_depfile(path: &Path) -> Result<Vec<PathBuf>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read dep file {}", path.display()))?;
    Ok(parse_depfile_text(&text))
}

fn parse_depfile_text(text: &str) -> Vec<PathBuf> {
    let joined = text.replace("\\\n", " ");
    let mut deps = Vec::new();
    for line in joined.lines() {
        let Some((_, rhs)) = line.split_once(':') else {
            continue;
        };
        for token in rhs.split_whitespace() {
            if token == "\\" {
                continue;
            }
            let dep = PathBuf::from(token);
            if !deps.contains(&dep) {
                deps.push(dep);
            }
        }
    }
    deps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_line() {
        let deps = parse_depfile_text("obj/main.o: src/main.cpp include/foo.h\n");
        assert_eq!(
            deps,
            [
                PathBuf::from("src/main.cpp"),
                PathBuf::from("include/foo.h")
            ]
        );
    }

    #[test]
    fn parses_line_continuations() {
        let deps = parse_depfile_text(
            "obj/main.o: src/main.cpp include/foo.h \\\n  include/bar.h include/foo.h\n",
        );
        assert_eq!(
            deps,
            [
                PathBuf::from("src/main.cpp"),
                PathBuf::from("include/foo.h"),
                PathBuf::from("include/bar.h"),
            ]
        );
    }

    #[test]
    fn ignores_system_and_multiple_rules() {
        let deps = parse_depfile_text(
            "obj/a.o: a.cpp /usr/include/stdio.h \\\n /usr/include/features.h\nobj/b.o: b.cpp\n",
        );
        assert_eq!(
            deps,
            [
                PathBuf::from("a.cpp"),
                PathBuf::from("/usr/include/stdio.h"),
                PathBuf::from("/usr/include/features.h"),
                PathBuf::from("b.cpp"),
            ]
        );
    }
}
