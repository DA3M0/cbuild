//! Project structure scanner for automatic target inference.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SourceFile {
    pub path: PathBuf,
    #[allow(dead_code)]
    pub language: SourceLanguage,
    pub has_main: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceLanguage {
    C,
    Cpp,
    Header,
    Unknown,
}

impl SourceLanguage {
    pub fn from_extension(ext: &str) -> Self {
        match ext.to_lowercase().as_str() {
            "c" => SourceLanguage::C,
            "cpp" | "cc" | "cxx" | "c++" => SourceLanguage::Cpp,
            "h" | "hpp" | "hxx" | "hh" => SourceLanguage::Header,
            _ => SourceLanguage::Unknown,
        }
    }

    pub fn is_source(self) -> bool {
        matches!(self, SourceLanguage::C | SourceLanguage::Cpp)
    }

    #[allow(dead_code)]
    pub fn is_header(self) -> bool {
        matches!(self, SourceLanguage::Header)
    }
}

#[derive(Debug, Clone)]
pub struct InferredTarget {
    pub name: String,
    pub target_type: InferredTargetType,
    pub sources: Vec<PathBuf>,
    pub includes: Vec<PathBuf>,
    pub defines: Vec<String>,
    pub dependencies: Vec<String>,
    #[allow(dead_code)]
    pub language: SourceLanguage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum InferredTargetType {
    Executable,
    StaticLibrary,
    SharedLibrary,
    InterfaceLibrary,
}

impl InferredTargetType {
    #[allow(dead_code)]
    pub fn to_cbuild_type(self) -> &'static str {
        match self {
            InferredTargetType::Executable => "executable",
            InferredTargetType::StaticLibrary => "static",
            InferredTargetType::SharedLibrary => "shared",
            InferredTargetType::InterfaceLibrary => "interface",
        }
    }
}

/// Scan project directory and infer targets from source structure.
pub fn scan_project(root: &Path) -> Result<Vec<InferredTarget>> {
    let mut source_files = Vec::new();
    collect_source_files(root, root, &mut source_files)?;

    if source_files.is_empty() {
        return Ok(Vec::new());
    }

    // Group sources by directory structure
    let mut dir_sources: HashMap<PathBuf, Vec<SourceFile>> = HashMap::new();
    for src in source_files {
        let parent = src.path.parent().unwrap_or(Path::new(".")).to_path_buf();
        dir_sources.entry(parent).or_default().push(src);
    }

    let mut targets = Vec::new();

    // Analyze each directory
    for (dir, sources) in dir_sources {
        if let Some(target) = analyze_directory(&dir, &sources, root)? {
            targets.push(target);
        }
    }

    // Merge targets that are likely the same (e.g., main.cpp + lib in same dir)
    targets = merge_targets(targets);

    // Detect dependencies between targets
    detect_dependencies(&mut targets);

    Ok(targets)
}

/// Recursively collect source files
fn collect_source_files(root: &Path, dir: &Path, files: &mut Vec<SourceFile>) -> Result<()> {
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("failed to read directory {}", dir.display()))?;

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        // Skip hidden files and directories
        if name_str.starts_with('.') {
            continue;
        }

        // Skip common build directories
        if matches!(name_str.as_ref(), "build" | "target" | "out" | "bin" | "obj" | ".git") {
            continue;
        }

        if entry.file_type()?.is_dir() {
            collect_source_files(root, &path, files)?;
        } else if let Some(ext) = path.extension() {
            let lang = SourceLanguage::from_extension(ext.to_string_lossy().as_ref());
            if lang != SourceLanguage::Unknown {
                let has_main = if lang.is_source() {
                    check_has_main(&path).unwrap_or(false)
                } else {
                    false
                };
                files.push(SourceFile {
                    path: path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
                    language: lang,
                    has_main,
                });
            }
        }
    }
    Ok(())
}

/// Check if a source file contains main function
fn check_has_main(path: &Path) -> Result<bool> {
    let content = std::fs::read_to_string(path)?;
    // Simple check for main function
    let content = content.replace('\r', "");
    let has_main = content.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("int main(") ||
        trimmed.starts_with("int main (") ||
        trimmed.contains("int main") && (trimmed.contains('(') || trimmed.contains("()"))
    });
    Ok(has_main)
}

/// Analyze a directory to infer target
fn analyze_directory(
    dir: &Path,
    sources: &[SourceFile],
    root: &Path,
) -> Result<Option<InferredTarget>> {
    if sources.is_empty() {
        return Ok(None);
    }

    // Separate sources by language
    let cpp_sources: Vec<_> = sources.iter().filter(|s| s.language == SourceLanguage::Cpp).collect();
    let c_sources: Vec<_> = sources.iter().filter(|s| s.language == SourceLanguage::C).collect();
    let _has_main = sources.iter().any(|s| s.has_main);

    // Determine target type
    let (target_type, language) = if !cpp_sources.is_empty() {
        (if sources.iter().any(|s| s.has_main) {
            InferredTargetType::Executable
        } else {
            InferredTargetType::StaticLibrary
        }, SourceLanguage::Cpp)
    } else if !c_sources.is_empty() {
        (if sources.iter().any(|s| s.has_main) {
            InferredTargetType::Executable
        } else {
            InferredTargetType::StaticLibrary
        }, SourceLanguage::C)
    } else {
        return Ok(None);
    };

    // Paths in `dir` and the sources are already project-relative
    // (collect_source_files strips the root prefix during collection).
    let rel_dir = dir;
    let name = if rel_dir.as_os_str().is_empty() || rel_dir == Path::new(".") {
        "app".to_string()
    } else {
        rel_dir.to_string_lossy()
            .replace(['/', '\\', '-'], "_")
    };

    // Collect include directories
    let mut includes = Vec::new();
    if root.join(rel_dir).join("include").exists() {
        includes.push(rel_dir.join("include"));
    }
    includes.push(rel_dir.to_path_buf());

    // Check for common include directories in ancestors
    for parent in rel_dir.ancestors() {
        let inc = parent.join("include");
        if inc.exists() && root.join(&inc).exists() && !includes.contains(&inc) {
            includes.push(inc.to_path_buf());
        }
    }

    // Collect all source paths
    let source_paths: Vec<PathBuf> = sources.iter().map(|s| s.path.clone()).collect();

    Ok(Some(InferredTarget {
        name,
        target_type,
        sources: source_paths,
        includes,
        defines: Vec::new(),
        dependencies: Vec::new(),
        language,
    }))
}

/// Merge targets that are likely the same
fn merge_targets(mut targets: Vec<InferredTarget>) -> Vec<InferredTarget> {
    if targets.len() <= 1 {
        return targets;
    }

    // Sort so shallower directories come first (parent names win on merge),
    // then by source count descending.
    targets.sort_by_key(|t| {
        let depth = t.sources.first().map(|p| p.components().count()).unwrap_or(0);
        (depth, std::cmp::Reverse(t.sources.len()))
    });

    let mut merged = Vec::new();
    for target in targets {
        // Check if this target can be merged with existing
        let mut merged_with_existing = false;
        for existing in &mut merged {
            if can_merge(existing, &target) {
                merge_into(existing, target.clone());
                merged_with_existing = true;
                break;
            }
        }
        if !merged_with_existing {
            merged.push(target);
        }
    }
    merged
}

fn can_merge(a: &InferredTarget, b: &InferredTarget) -> bool {
    // Same directory or parent/child
    let a_dir = a.sources.first().and_then(|p| p.parent());
    let b_dir = b.sources.first().and_then(|p| p.parent());
    
    match (a_dir, b_dir) {
        (Some(a), Some(b)) => a == b || a.starts_with(b) || b.starts_with(a),
        _ => false,
    }
}

fn merge_into(a: &mut InferredTarget, b: InferredTarget) {
    // Merge sources
    for src in b.sources {
        if !a.sources.contains(&src) {
            a.sources.push(src);
        }
    }
    // Merge includes
    for inc in b.includes {
        if !a.includes.contains(&inc) {
            a.includes.push(inc);
        }
    }
    // Merge dependencies
    for dep in b.dependencies {
        if !a.dependencies.contains(&dep) {
            a.dependencies.push(dep);
        }
    }
    // Update target type if needed
    if b.target_type == InferredTargetType::Executable {
        a.target_type = InferredTargetType::Executable;
    }
}

/// Detect dependencies between targets based on include paths and source references
fn detect_dependencies(targets: &mut [InferredTarget]) {
    for i in 0..targets.len() {
        for j in 0..targets.len() {
            if i == j {
                continue;
            }
            let target_i = &targets[i];
            let target_j = &targets[j];

            // Check if target_i includes headers from target_j
            let mut new_deps = Vec::new();
            for inc in &target_i.includes {
                for src_j in &target_j.sources {
                    if src_j.starts_with(inc) {
                        new_deps.push(target_j.name.clone());
                        break;
                    }
                }
            }
            targets[i].dependencies.extend(new_deps);
        }
    }

    // Deduplicate dependencies
    for target in targets {
        target.dependencies.sort();
        target.dependencies.dedup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_scan_simple_project() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        // Create project structure
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.cpp"), "int main() { return 0; }").unwrap();
        fs::create_dir_all(root.join("src/lib")).unwrap();
        fs::write(root.join("src/lib/util.cpp"), "int util() { return 42; }").unwrap();
        fs::write(root.join("src/lib/util.h"), "#pragma once\nint util();").unwrap();

        let targets = scan_project(root).unwrap();
        // src/ and src/lib/ merge into one target (parent directory wins)
        assert_eq!(targets.len(), 1);
        let target = &targets[0];
        assert_eq!(target.name, "src");
        assert_eq!(target.target_type, InferredTargetType::Executable);
        assert_eq!(target.sources.len(), 3);
    }

    #[test]
    fn test_scan_multiple_dirs() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        // App with main
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(root.join("app/main.cpp"), "int main() { return 0; }").unwrap();

        // Library
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::write(root.join("lib/lib.cpp"), "int lib() { return 1; }").unwrap();
        fs::write(root.join("lib/lib.h"), "#pragma once\nint lib();").unwrap();

        let targets = scan_project(root).unwrap();
        assert_eq!(targets.len(), 2);
        
        let app = targets.iter().find(|t| t.name == "app").unwrap();
        assert_eq!(app.target_type, InferredTargetType::Executable);
        
        let lib = targets.iter().find(|t| t.name == "lib").unwrap();
        assert_eq!(lib.target_type, InferredTargetType::StaticLibrary);
    }

    #[test]
    fn test_has_main_detection() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        
        fs::write(root.join("main.cpp"), "int main() { return 0; }").unwrap();
        fs::write(root.join("util.cpp"), "int util() { return 1; }").unwrap();
        
        assert!(check_has_main(&root.join("main.cpp")).unwrap());
        assert!(!check_has_main(&root.join("util.cpp")).unwrap());
    }
}