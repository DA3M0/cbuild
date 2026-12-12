//! Makefile parser for cbuild configuration extraction.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};

#[derive(Debug, Clone, Default)]
pub struct MakefileProject {
    pub variables: HashMap<String, String>,
    pub targets: Vec<MakeTarget>,
    pub phony_targets: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MakeTarget {
    pub name: String,
    pub dependencies: Vec<String>,
    pub commands: Vec<String>,
    pub is_phony: bool,
    pub is_pattern: bool,
}

impl MakeTarget {
    pub fn is_executable_target(&self) -> bool {
        // Heuristic: targets that produce executables typically
        // - have .c/.cpp/.cc/.cxx source files in dependencies
        // - don't end with .o/.a/.so
        // - have link commands in their recipe
        let name = &self.name;
        
        if name.ends_with(".o") || name.ends_with(".a") || name.ends_with(".so") {
            return false;
        }
        
        // Check if any command looks like linking
        let has_link = self.commands.iter().any(|cmd| {
            let cmd = cmd.trim();
            cmd.starts_with("$(CC)") || cmd.starts_with("$(CXX)") ||
            cmd.contains("gcc") || cmd.contains("g++") || cmd.contains("clang") ||
            cmd.contains("-o") && cmd.contains(".o")
        });
        
        // Has source file dependencies
        let has_src_deps = self.dependencies.iter().any(|dep| {
            dep.ends_with(".c") || dep.ends_with(".cpp") || 
            dep.ends_with(".cc") || dep.ends_with(".cxx") || dep.ends_with(".c")
        });
        
        has_link || has_src_deps
    }

    pub fn is_library_target(&self) -> bool {
        let name = &self.name;
        name.ends_with(".a") || name.ends_with(".so") || 
        name.ends_with(".dylib") || name.ends_with(".dll")
    }

    pub fn is_object_target(&self) -> bool {
        self.name.ends_with(".o") || self.name.ends_with(".obj")
    }
}

/// Parse a Makefile and extract project configuration.
pub fn parse_makefile(path: &Path) -> Result<MakefileProject> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;

    let mut project = MakefileProject::default();
    let lines: Vec<&str> = content.lines().collect();

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;

        // Skip comments and empty lines
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }

        // Handle variable assignments (VAR = value, VAR := value, VAR += value, VAR ?= value)
        if let Some((var, value)) = parse_variable_assignment(trimmed) {
            project.variables.insert(var, value);
            continue;
        }

        // Check for .PHONY
        if trimmed.starts_with(".PHONY")
            && let Some(phony) = parse_phony(trimmed) {
                project.phony_targets.extend(phony);
                continue;
            }

        // Parse target rules: target: dependencies
        if let Some((target, deps)) = parse_target_rule(trimmed) {
            let is_pattern = target.contains('%');
            let mut target = MakeTarget {
                name: target,
                dependencies: parse_dependencies_owned(deps),
                commands: Vec::new(),
                is_phony: false,
                is_pattern,
            };

            // Read commands (lines starting with tab)
            while i < lines.len() {
                let cmd_line = lines[i];
                if cmd_line.starts_with('\t') {
                    target.commands.push(cmd_line.strip_prefix('\t').unwrap().to_string());
                    i += 1;
                } else if cmd_line.trim().is_empty() || cmd_line.trim().starts_with('#') {
                    i += 1;
                } else {
                    break;
                }
            }

            project.targets.push(target);
            continue;
        }
    }

    // .PHONY declarations usually trail the targets; resolve is_phony
    // in a second pass once all declarations are known.
    for target in &mut project.targets {
        target.is_phony = project.phony_targets.contains(&target.name);
    }

    Ok(project)
}

/// Parse variable assignment: VAR = value, VAR := value, VAR += value, VAR ?= value
fn parse_variable_assignment(line: &str) -> Option<(String, String)> {
    let operators = [":=", "+=", "?=", "="];
    for op in &operators {
        if let Some(idx) = line.find(op) {
            let var = line[..idx].trim().to_string();
            let value = line[idx + op.len()..].trim().to_string();
            if !var.is_empty() && is_valid_make_var(&var) {
                return Some((var, value));
            }
        }
    }
    None
}

fn is_valid_make_var(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse .PHONY declaration
fn parse_phony(line: &str) -> Option<Vec<String>> {
    if let Some(rest) = line.strip_prefix(".PHONY") {
        let rest = rest.trim_start_matches(':').trim();
        if rest.is_empty() {
            return Some(Vec::new());
        }
        Some(rest.split_whitespace().map(|s| s.to_string()).collect())
    } else {
        None
    }
}

/// Parse target rule: target: dependencies
fn parse_target_rule(line: &str) -> Option<(String, String)> {
    // Find the first colon that's not escaped
    let mut colon_idx = None;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if c == '\\' && !escaped {
            escaped = true;
        } else if c == ':' && !escaped {
            colon_idx = Some(i);
            break;
        } else {
            escaped = false;
        }
    }

    if let Some(idx) = colon_idx {
        let target = line[..idx].trim().to_string();
        let deps = line[idx + 1..].trim().to_string();
        Some((target, deps))
    } else {
        None
    }
}

/// Parse dependencies string into vector
fn parse_dependencies(deps: &str) -> Vec<String> {
    deps.split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

/// Parse dependencies string into vector (accepts String for convenience)
fn parse_dependencies_owned(deps: String) -> Vec<String> {
    parse_dependencies(&deps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_makefile() {
        let makefile = r#"
CC = gcc
CFLAGS = -Wall -O2
LDFLAGS = -lm

all: myapp

myapp: main.o utils.o
	$(CC) -o $@ $^ $(LDFLAGS)

main.o: main.c
	$(CC) $(CFLAGS) -c $< -o $@

utils.o: utils.c
	$(CC) $(CFLAGS) -c $< -o $@

clean:
	rm -f *.o myapp

.PHONY: all clean
"#;
        let project = {
        // Inline helper: parse from a string using the real parser
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("Makefile"), makefile).unwrap();
        parse_makefile(&tmp.path().join("Makefile")).unwrap()
    };
        
        assert_eq!(project.variables.get("CC"), Some(&"gcc".to_string()));
        assert_eq!(project.variables.get("CFLAGS"), Some(&"-Wall -O2".to_string()));
        
        assert_eq!(project.targets.len(), 5);
        
        let all_target = project.targets.iter().find(|t| t.name == "all").unwrap();
        assert_eq!(all_target.dependencies, vec!["myapp"]);
        assert!(all_target.is_phony);
        
        let myapp = project.targets.iter().find(|t| t.name == "myapp").unwrap();
        assert_eq!(myapp.dependencies, vec!["main.o", "utils.o"]);
        assert!(!myapp.commands.is_empty());
        
        let clean = project.targets.iter().find(|t| t.name == "clean").unwrap();
        assert!(clean.is_phony);
    }

    #[test]
    fn test_parse_variable_assignment() {
        assert_eq!(parse_variable_assignment("CC = gcc"), Some(("CC".to_string(), "gcc".to_string())));
        assert_eq!(parse_variable_assignment("CFLAGS := -Wall -O2"), Some(("CFLAGS".to_string(), "-Wall -O2".to_string())));
        assert_eq!(parse_variable_assignment("OBJS += main.o"), Some(("OBJS".to_string(), "main.o".to_string())));
        assert_eq!(parse_variable_assignment("VERSION ?= 1.0"), Some(("VERSION".to_string(), "1.0".to_string())));
        assert_eq!(parse_variable_assignment("not_a_var"), None);
    }

    #[test]
    fn test_parse_phony() {
        assert_eq!(parse_phony(".PHONY: all clean"), Some(vec!["all".to_string(), "clean".to_string()]));
        assert_eq!(parse_phony(".PHONY:"), Some(vec![]));
        assert_eq!(parse_phony("not_phony"), None);
    }

    #[test]
    fn test_parse_target_rule() {
        assert_eq!(
            parse_target_rule("all: main.o utils.o"),
            Some(("all".to_string(), "main.o utils.o".to_string()))
        );
        assert_eq!(
            parse_target_rule("main.o: main.c utils.h"),
            Some(("main.o".to_string(), "main.c utils.h".to_string()))
        );
        assert_eq!(
            parse_target_rule("clean:"),
            Some(("clean".to_string(), "".to_string()))
        );
        assert_eq!(
            parse_target_rule("%.o: %.c"),
            Some(("%.o".to_string(), "%.c".to_string()))
        );
    }

    #[test]
    fn test_target_heuristics() {
        let target = MakeTarget {
            name: "myapp".to_string(),
            dependencies: vec!["main.o".to_string()],
            commands: vec!["gcc -o myapp main.o".to_string()],
            is_phony: false,
            is_pattern: false,
        };
        assert!(target.is_executable_target());
        assert!(!target.is_library_target());
        assert!(!target.is_object_target());

        let lib = MakeTarget {
            name: "libfoo.a".to_string(),
            dependencies: vec![],
            commands: vec![],
            is_phony: false,
            is_pattern: false,
        };
        assert!(lib.is_library_target());

        let obj = MakeTarget {
            name: "main.o".to_string(),
            dependencies: vec![],
            commands: vec![],
            is_phony: false,
            is_pattern: false,
        };
        assert!(obj.is_object_target());
    }
}

