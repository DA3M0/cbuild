//! CMakeLists.txt parser for cbuild configuration extraction.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct CMakeProject {
    pub name: Option<String>,
    pub version: Option<String>,
    pub cxx_standard: Option<String>,
    pub targets: Vec<CMakeTarget>,
    pub include_directories: Vec<PathBuf>,
    pub compile_definitions: HashMap<String, Option<String>>,
    pub link_libraries: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct CMakeTarget {
    pub name: String,
    pub target_type: CMakeTargetType,
    pub sources: Vec<PathBuf>,
    pub include_directories: Vec<PathBuf>,
    pub compile_definitions: HashMap<String, Option<String>>,
    pub compile_options: Vec<String>,
    pub link_libraries: Vec<String>,
    pub properties: HashMap<String, String>,
    /// From target_compile_options() (visibility keywords stripped).
    pub flags: Vec<String>,
    /// From target_compile_features() (cxx_std_XX entries only).
    pub cxx_standard: Option<String>,
    /// Directory containing the CMakeLists.txt that defines this target.
    pub dir: PathBuf,
    /// target_include_directories marked PRIVATE.
    pub private_include_directories: Vec<PathBuf>,
    /// target_link_libraries marked PRIVATE.
    pub private_link_libraries: Vec<String>,
}

/// Split a per-target command's args by visibility keyword: (public, private).
/// `target <VIS> args...` — args before any keyword are public (CMake
/// legacy semantics).
fn split_visibility(
    args: &str,
    project: &mut CMakeProject,
    mut public: impl FnMut(&mut CMakeTarget, &[String]),
    mut private: impl FnMut(&mut CMakeTarget, &[String]),
) {
    apply_target_kv_project(project, args, |t, rest| {
        let mut public_args = Vec::new();
        let mut private_args = Vec::new();
        let mut current_visibility = "public";
        for arg in rest {
            match arg.to_uppercase().as_str() {
                "PUBLIC" | "INTERFACE" => current_visibility = "public",
                "PRIVATE" => current_visibility = "private",
                _ => {
                    if current_visibility == "private" {
                        private_args.push(arg.clone());
                    } else {
                        public_args.push(arg.clone());
                    }
                }
            }
        }
        if !public_args.is_empty() {
            public(t, &public_args);
        }
        if !private_args.is_empty() {
            private(t, &private_args);
        }
    });
}

/// Like apply_target_kv but passes all args after the target name (and
/// visibility keyword) without filtering.
fn apply_target_kv_project<F>(project: &mut CMakeProject, args: &str, mut apply: F)
where
    F: FnMut(&mut CMakeTarget, &[String]),
{
    let args = split_cmake_args(args);
    if args.is_empty() {
        return;
    }
    let name = &args[0];
    let Some(target) = project.targets.iter_mut().find(|t| &t.name == name) else {
        return;
    };
    apply(target, &args[1..]);
}

/// Apply per-target key-value style commands (first arg = target name,
/// second may be a PUBLIC/PRIVATE/INTERFACE keyword, rest = values).
fn apply_target_kv<F>(project: &mut CMakeProject, args: &str, mut apply: F)
where
    F: FnMut(&mut CMakeTarget, &[String]),
{
    let args = split_cmake_args(args);
    if args.is_empty() {
        return;
    }
    let name = &args[0];
    let Some(target) = project.targets.iter_mut().find(|t| &t.name == name) else {
        return;
    };
    let mut rest = &args[1..];
    if let Some(first) = rest.first()
        && matches!(first.to_uppercase().as_str(), "PUBLIC" | "PRIVATE" | "INTERFACE")
    {
        rest = &rest[1..];
    }
    apply(target, rest);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub enum CMakeTargetType {
    #[default]
    Executable,
    StaticLibrary,
    SharedLibrary,
    ModuleLibrary,
    InterfaceLibrary,
    Unknown,
}

impl CMakeTargetType {
    #[allow(dead_code)]
    #[allow(dead_code)]
    pub fn to_cbuild_type(self) -> &'static str {
        match self {
            CMakeTargetType::Executable => "executable",
            CMakeTargetType::StaticLibrary => "static",
            CMakeTargetType::SharedLibrary | CMakeTargetType::ModuleLibrary => "shared",
            CMakeTargetType::InterfaceLibrary => "interface",
            CMakeTargetType::Unknown => "executable",
        }
    }
}

/// Parse a CMakeLists.txt file and extract project configuration.
pub fn parse_cmake(path: &Path) -> Result<crate::cmake::CMakeProject> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;

    let mut project = CMakeProject::default();
    let lines: Vec<&str> = content.lines().collect();

    // Pass 1: collect all set(VAR value) definitions so `${VAR}` references
    // in later commands can be expanded.
    let mut variables: HashMap<String, String> = HashMap::new();
    for line in &lines {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((_, args)) = parse_command(line, "set") {
            let args = split_cmake_args(args);
            if args.len() >= 2 {
                // Only single-value sets are expandable; lists stay literal.
                variables.insert(args[0].clone(), args[1].clone());
            }
        }
    }

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        i += 1;

        if line.starts_with('#') || line.is_empty() {
            continue;
        }

        // Handle line continuations and multi-line command calls:
        // CMake allows a command to span lines until its parens balance
        // (e.g. `add_library(foo\n  a.c\n  b.c)`), plus `\` continuations.
        let mut full_line = line.to_string();
        let mut open_parens = unbalanced_parens(&full_line);
        while (open_parens > 0 || full_line.ends_with('\\')) && i < lines.len() {
            if full_line.ends_with('\\') {
                full_line.pop();
            }
            full_line.push(' ');
            full_line.push_str(lines[i].trim());
            open_parens = unbalanced_parens(&full_line);
            i += 1;
        }
        // Expand ${VAR} references (single pass; unknown vars become empty
        // so `${CMAKE_CURRENT_SOURCE_DIR}` style paths resolve relative).
        let expanded = expand_cmake_vars(
            &full_line,
            &variables,
            path.parent().unwrap_or(Path::new(".")),
        );
        let line = expanded.trim();

        if let Some((_, args)) = parse_command(line, "project") {
            parse_project_args(args, &mut project);
        } else if let Some((_, args)) = parse_command(line, "set") {
            parse_set_command(args, &mut project);
        } else if let Some((cmd, args)) =
            parse_any_command(line, &["add_executable", "add_library"])
        {
            if let Some(mut target) = parse_target(cmd, args) {
                target.dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
                project.targets.push(target);
            }
        } else if let Some((_, args)) = parse_command(line, "include_directories") {
            for arg in split_cmake_args(args) {
                let path = PathBuf::from(arg.trim());
                if !project.include_directories.contains(&path) {
                    project.include_directories.push(path);
                }
            }
        } else if let Some((_, args)) = parse_command(line, "target_include_directories") {
            split_visibility(args, &mut project, |t, dirs| {
                for d in dirs {
                    let p = PathBuf::from(d);
                    if !t.include_directories.contains(&p) {
                        t.include_directories.push(p);
                    }
                }
            }, |t, dirs| {
                for d in dirs {
                    let p = PathBuf::from(d);
                    if !t.private_include_directories.contains(&p) {
                        t.private_include_directories.push(p);
                    }
                }
            });
        } else if let Some((_, args)) = parse_command(line, "target_link_libraries") {
            split_visibility(args, &mut project, |t, libs| {
                t.link_libraries.extend(libs.iter().cloned());
            }, |t, libs| {
                t.private_link_libraries.extend(libs.iter().cloned());
            });
        } else if let Some((_, args)) = parse_command(line, "target_compile_options") {
            apply_target_kv(&mut project, args, |t, flags| t.flags.extend(flags.iter().cloned()));
        } else if let Some((_, args)) = parse_command(line, "target_compile_features") {
            apply_target_kv(&mut project, args, |t, feats| {
                for f in feats {
                    if let Some(std) = f.strip_prefix("cxx_std_") {
                        t.cxx_standard = Some(std.to_string());
                    }
                }
            });
        } else if let Some((_, args)) = parse_command(line, "add_subdirectory") {
            for arg in split_cmake_args(args) {
                let sub_path = path.parent().unwrap().join(arg.trim()).join("CMakeLists.txt");
                if sub_path.exists()
                    && let Ok(sub_project) = parse_cmake(&sub_path)
                {
                        project.targets.extend(sub_project.targets);
                        project.include_directories.extend(sub_project.include_directories);
                }
            }
        }
        // target_* command variants are intentionally not parsed: the
        // add_executable/add_library source lists carry what cbuild needs.
    }

    Ok(project)
}

/// Parse add_executable/add_library target
fn parse_target(cmd: &str, args: &str) -> Option<CMakeTarget> {
    let args = split_cmake_args(args);
    if args.is_empty() {
        return None;
    }

    let name = args[0].to_string();
    // Targets named via unresolvable variables (${ARGN}, function params)
    // or with no real sources cannot be migrated.
    if name.contains("${") || name.contains('$') {
        return None;
    }
    // ALIAS and IMPORTED targets are references, not buildable units.
    if args[1..].iter().any(|a| matches!(a.to_uppercase().as_str(), "ALIAS" | "IMPORTED")) {
        return None;
    }
    let target_type = match cmd {
        "add_executable" => CMakeTargetType::Executable,
        "add_library" => {
            if args.len() > 1 {
                match args[1].to_uppercase().as_str() {
                    "STATIC" => CMakeTargetType::StaticLibrary,
                    "SHARED" => CMakeTargetType::SharedLibrary,
                    "MODULE" => CMakeTargetType::ModuleLibrary,
                    "INTERFACE" => CMakeTargetType::InterfaceLibrary,
                    // No keyword: CMake defaults to STATIC when
                    // BUILD_SHARED_LIBS is off (the common case).
                    _ => CMakeTargetType::StaticLibrary,
                }
            } else {
                CMakeTargetType::StaticLibrary
            }
        }
        _ => CMakeTargetType::Unknown,
    };

    let sources_start = if cmd == "add_library" && args.len() > 1 && is_library_type(&args[1]) {
        2
    } else {
        1
    };

    let mut target = CMakeTarget {
        name,
        target_type,
        sources: Vec::new(),
        include_directories: Vec::new(),
        compile_definitions: HashMap::new(),
        compile_options: Vec::new(),
        link_libraries: Vec::new(),
        properties: HashMap::new(),
        flags: Vec::new(),
        cxx_standard: None,
        dir: PathBuf::new(),
        private_include_directories: Vec::new(),
        private_link_libraries: Vec::new(),
    };

    for arg in &args[sources_start..] {
        let arg = arg.trim();
        if arg.is_empty() || arg.contains("${") || arg.starts_with("$") {
            continue; // unresolvable function parameters (${ARGN} etc.)
        }
        target.sources.push(PathBuf::from(arg));
    }

    if target.sources.is_empty() {
        return None; // nothing migrated for this target
    }

    Some(target)
}

/// Count parens outside double-quoted strings (may be negative).
fn unbalanced_parens(line: &str) -> i64 {
    let mut depth: i64 = 0;
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next(); // skip escaped char
            }
            '"' => in_quotes = !in_quotes,
            '(' if !in_quotes => depth += 1,
            ')' if !in_quotes => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// Expand `${VAR}` references in a CMake line.
///
/// - `set()`-defined variables resolve to their value
/// - `CMAKE_CURRENT_SOURCE_DIR` resolves to the CMakeLists directory
/// - `CMAKE_CURRENT_BINARY_DIR` resolves to the same directory (build
///   outputs are not reproducible; the config is a starting point)
/// - unknown variables expand to empty, making dependent items skippable
fn expand_cmake_vars(line: &str, vars: &HashMap<String, String>, dir: &Path) -> String {
    let mut out = String::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{'
            && let Some(close) = line[i..].find('}')
        {
                let var = &line[i + 2..i + close];
                let value = match var {
                    "CMAKE_CURRENT_SOURCE_DIR" | "CMAKE_CURRENT_BINARY_DIR" => {
                        dir.to_string_lossy().to_string()
                    }
                    _ => vars.get(var).cloned().unwrap_or_default(),
                };
                out.push_str(&value);
                i += close + 1;
                continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Parse a command like `command(args...)` returning (command_name, args_string)
fn parse_command<'a>(line: &'a str, cmd: &'a str) -> Option<(&'a str, &'a str)> {
    let prefix = format!("{cmd}(");
    if line.starts_with(&prefix) && line.ends_with(')') {
        Some((cmd, &line[prefix.len()..line.len() - 1]))
    } else {
        None
    }
}

/// Parse any of the given commands
fn parse_any_command<'a>(line: &'a str, cmds: &[&'a str]) -> Option<(&'a str, &'a str)> {
    for cmd in cmds {
        if let Some(result) = parse_command(line, cmd) {
            return Some(result);
        }
    }
    None
}

/// Parse project() command arguments
fn parse_project_args(args: &str, project: &mut CMakeProject) {
    let args = split_cmake_args(args);
    if !args.is_empty() {
        project.name = Some(args[0].to_string());
    }
    for arg in args.iter().skip(1) {
        if arg.starts_with("VERSION") {
            if let Some(version) = args.iter().skip_while(|a| *a != "VERSION").nth(1) {
                project.version = Some(version.to_string());
            }
        } else if arg == "LANGUAGES" {
            // Could parse languages
        }
    }
}

/// Parse set() command
fn parse_set_command(args: &str, project: &mut CMakeProject) {
    let args = split_cmake_args(args);
    if args.len() >= 2 {
        let var = &args[0];
        let value = &args[1..].join(" ");
        if var == "CMAKE_CXX_STANDARD" {
            project.cxx_standard = Some(value.to_string());
        } else if var == "CMAKE_C_STANDARD" {
            // Could store C standard
        }
    }
}

fn is_library_type(s: &str) -> bool {
    matches!(
        s.to_uppercase().as_str(),
        "STATIC" | "SHARED" | "MODULE" | "INTERFACE"
    )
}

/// Split CMake arguments respecting quoted strings
fn split_cmake_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
            }
            ' ' | '\t' | '\n' if !in_quotes => {
                if !current.is_empty() {
                    args.push(current.trim().to_string());
                    current.clear();
                }
            }
            _ => {
                current.push(c);
            }
        }
    }
    if !current.is_empty() {
        args.push(current.trim().to_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_cmake() {
        let cmake = r#"
cmake_minimum_required(VERSION 3.10)
project(MyProject VERSION 1.0.0 LANGUAGES CXX)

add_executable(myapp src/main.cpp src/utils.cpp)
add_library(mylib STATIC src/lib.cpp)
target_include_directories(mylib PUBLIC include)
target_link_libraries(mylib PUBLIC pthread)
"#;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("CMakeLists.txt"), cmake).unwrap();
        let project = parse_cmake(&tmp.path().join("CMakeLists.txt")).unwrap();
        assert_eq!(project.name, Some("MyProject".to_string()));
        assert_eq!(project.version, Some("1.0.0".to_string()));
        assert_eq!(project.targets.len(), 2);
        assert_eq!(project.targets[0].name, "myapp");
        assert_eq!(project.targets[0].target_type, CMakeTargetType::Executable);
        assert_eq!(project.targets[1].name, "mylib");
        assert_eq!(project.targets[1].target_type, CMakeTargetType::StaticLibrary);
    }

    #[test]
    fn test_split_cmake_args() {
        let args = split_cmake_args(r#"STATIC src/lib.cpp "src/with spaces.cpp""#);
        assert_eq!(args, vec!["STATIC", "src/lib.cpp", "src/with spaces.cpp"]);
    }
}



#[cfg(test)]
mod debug_tests {
    use super::*;

    #[test]
    fn debug_parse_files_recursive() {
        let project = parse_cmake(Path::new("/tmp/llama-migrate4/CMakeLists.txt")).unwrap();
        let mut names: Vec<&str> = project.targets.iter().map(|t| t.name.as_str()).collect();
        names.sort();
        eprintln!("DBG total={}", names.len());
        for n in &names { eprintln!("DBG-NAME {}", n); }
    }

    #[test]
    fn debug_parse_files() {
        for p in ["/tmp/llama-migrate4/ggml/CMakeLists.txt",
                  "/tmp/llama-migrate4/ggml/src/CMakeLists.txt",
                  "/tmp/llama-migrate4/src/CMakeLists.txt"] {
            let path = Path::new(p);
            if !path.exists() { eprintln!("DBG {} MISSING", p); continue; }
            let project = parse_cmake(path).unwrap();
            eprintln!("DBG {} -> {} targets", p, project.targets.len());
            for t in &project.targets {
                eprintln!("   {} type={:?} srcs={}", t.name, t.target_type, t.sources.len());
            }
        }
    }
}
