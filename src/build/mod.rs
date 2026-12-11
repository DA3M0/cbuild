use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::{self, Resolved, TargetDef};
use crate::executor::{self, Job};
use crate::graph;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildSummary {
    pub rebuilt: usize,
    pub reused: usize,
}

pub fn cmd_build(
    root: &Path,
    target_arg: Option<&str>,
    profile_name: &str,
    verbose: bool,
) -> Result<BuildSummary> {
    let resolved = config::load(root)?;
    let profile = resolve_profile(&resolved, profile_name)?.clone();
    let target_name = resolve_target(&resolved, target_arg)?;
    let def = resolved
        .config
        .target
        .get(&target_name)
        .with_context(|| format!("unknown target `{target_name}`"))?;

    match def {
        TargetDef::Executable(_) | TargetDef::Static(_) | TargetDef::Shared(_) => {}
        TargetDef::Interface(_) => {
            println!("nothing to build for `{target_name}`");
            return Ok(BuildSummary { rebuilt: 0, reused: 0 });
        }
        TargetDef::Custom(_) => bail!("custom targets are not supported yet (Step 8)"),
    }

    let tc = crate::toolchain::Toolchain::detect(&resolved.config.toolchain)
        .context("toolchain detection failed")?;

    let plan = graph::plan(&resolved, root, profile_name, &profile, &tc, &target_name)?;
    for dir in &plan.dirs {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    for node in &plan.nodes {
        if let Some(output) = &node.output {
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create {}", parent.display()))?;
            }
        }
    }

    let state_dir = root
        .join("build")
        .join(profile_name)
        .join(".cbuild");
    std::fs::create_dir_all(&state_dir)?;
    let state = crate::state::State::open(&state_dir.join("state"))?;

    let mut fingerprints: Vec<String> = Vec::with_capacity(plan.nodes.len());
    let mut rebuilt = 0;
    let mut reused = 0;

    for node in &plan.nodes {
        let entry = state.get(&node.key)?;
        let input_hashes: Vec<String> = node
            .deps
            .iter()
            .map(|&i| fingerprints[i].clone())
            .collect();

        let effective = match (&node.source, &entry) {
            (Some(source), Some(entry)) => graph::fingerprint::compile_input_hash(
                root,
                &node.key,
                source,
                &entry.dep_files,
            ),
            _ => Some(graph::fingerprint::aggregate_input_hash(
                &node.key,
                &input_hashes,
            )),
        };

        if let (Some(effective), Some(entry)) = (&effective, &entry) {
            if *effective == entry.input_hash {
                fingerprints.push(entry.input_hash.clone());
                reused += 1;
                continue;
            }
        }

        executor::run_job(
            &Job {
                program: node.program.clone(),
                args: node.args.clone(),
                label: node.label.clone(),
                cwd: root.to_owned(),
            },
            verbose,
        )?;
        rebuilt += 1;

        let hash = match (&node.source, &node.dep_file) {
            (Some(source), Some(dep_file)) => {
                let dep_files = crate::scan::parse_depfile(&root.join(dep_file))
                    .unwrap_or_else(|_| Vec::new())
                    .into_iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>();
                let hash = graph::fingerprint::compile_input_hash(root, &node.key, source, &dep_files)
                    .context("source disappeared during build")?;
                state.put(
                    &node.key,
                    &crate::state::Entry {
                        input_hash: hash.clone(),
                        dep_files,
                    },
                )?;
                hash
            }
            _ => {
                let hash =
                    graph::fingerprint::aggregate_input_hash(&node.key, &input_hashes);
                state.put(
                    &node.key,
                    &crate::state::Entry {
                        input_hash: hash.clone(),
                        dep_files: Vec::new(),
                    },
                )?;
                hash
            }
        };
        fingerprints.push(hash);
    }

    println!(
        "Built `{}` ({} rebuilt, {} reused, profile {profile_name})",
        plan.target,
        rebuilt,
        reused
    );
    Ok(BuildSummary { rebuilt, reused })
}

pub fn cmd_run(
    root: &Path,
    target_arg: Option<&str>,
    profile_name: &str,
    args: &[String],
    verbose: bool,
) -> Result<()> {
    {
        let resolved = config::load(root)?;
        let target_name = resolve_target(&resolved, target_arg)?;
        let def = resolved
            .config
            .target
            .get(&target_name)
            .with_context(|| format!("unknown target `{target_name}`"))?;
        if !matches!(def, TargetDef::Executable(_)) {
            bail!(
                "`cbuild run` requires an executable target, but `{target_name}` is {}",
                def.kind()
            );
        }
    }

    cmd_build(root, target_arg, profile_name, verbose)?;

    let binary = {
        let resolved = config::load(root)?;
        let target_name = resolve_target(&resolved, target_arg)?;
        root.join("build")
            .join(profile_name)
            .join(target_name)
    };
    let status = Command::new(&binary)
        .args(args)
        .current_dir(root)
        .status()
        .with_context(|| format!("failed to run {}", binary.display()))?;

    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

pub fn cmd_graph(root: &Path, dot: bool) -> Result<()> {
    let resolved = config::load(root)?;
    if dot {
        print_dot(&resolved);
    } else {
        print_tree(&resolved)?;
    }
    Ok(())
}

fn print_tree(resolved: &Resolved) -> Result<()> {
    let root_target = resolved.default_target()?;
    println!("{root_target} [{}]", kind(resolved, root_target));
    let mut out = String::new();
    tree(resolved, root_target, "", &mut out);
    print!("{out}");
    Ok(())
}

fn tree(resolved: &Resolved, name: &str, prefix: &str, out: &mut String) {
    let deps = resolved.config.target[name].deps();
    for (i, dep) in deps.iter().enumerate() {
        let last = i + 1 == deps.len();
        out.push_str(&format!(
            "{prefix}{} {dep} [{}]\n",
            if last { "└──" } else { "├──" },
            kind(resolved, dep)
        ));
        let child_prefix = if last {
            format!("{prefix}    ")
        } else {
            format!("{prefix}│   ")
        };
        tree(resolved, dep, &child_prefix, out);
    }
}

fn kind(resolved: &Resolved, name: &str) -> &'static str {
    resolved.config.target[name].kind()
}

fn print_dot(resolved: &Resolved) {
    println!("digraph cbuild {{");
    for name in resolved.config.target.keys() {
        println!("  \"{name}\";");
    }
    for (name, def) in &resolved.config.target {
        for dep in def.deps() {
            println!("  \"{name}\" -> \"{dep}\";");
        }
    }
    println!("}}");
}

fn resolve_profile<'a>(
    resolved: &'a Resolved,
    profile_name: &str,
) -> Result<&'a config::Profile> {
    resolved.profiles.get(profile_name).with_context(|| {
        let available = resolved
            .profiles
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!("unknown profile `{profile_name}` (available: {available})")
    })
}

fn resolve_target(resolved: &Resolved, target_arg: Option<&str>) -> Result<String> {
    match target_arg {
        Some(name) => Ok(name.to_owned()),
        None => Ok(resolved.default_target()?.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn end_to_end_build_hello_world() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[profile.debug]
cxx-standard = "c++17"
flags = ["-O0", "-g"]

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#,
        );
        write(
            root,
            "src/main.cpp",
            r#"#include <cstdio>
int main() { std::puts("hello from cbuild"); return 0; }
"#,
        );

        cmd_build(root, None, "debug", false).unwrap();

        let binary = root.join("build/debug/app");
        assert!(binary.is_file(), "binary missing at {}", binary.display());

        let output = Command::new(&binary).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "hello from cbuild"
        );
    }

    #[test]
    fn end_to_end_exe_with_static_lib() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "static"
sources = ["lib/**.cpp"]
includes = ["include"]
"#,
        );
        write(
            root,
            "include/core.h",
            "int answer();\n",
        );
        write(
            root,
            "lib/core.cpp",
            "int answer() { return 42; }\n",
        );
        write(
            root,
            "src/main.cpp",
            r#"#include <cstdio>
#include "core.h"
int main() { std::printf("%d\n", answer()); return 0; }
"#,
        );

        cmd_build(root, None, "debug", false).unwrap();
        assert!(root.join("build/debug/libcore.a").is_file());

        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
    }

    #[test]
    fn end_to_end_exe_with_shared_lib() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "shared"
sources = ["lib/**.cpp"]
includes = ["include"]
"#,
        );
        write(root, "include/core.h", "int answer();\n");
        write(root, "lib/core.cpp", "int answer() { return 42; }\n");
        write(
            root,
            "src/main.cpp",
            r#"#include <cstdio>
#include "core.h"
int main() { std::printf("%d\n", answer()); return 0; }
"#,
        );

        cmd_build(root, None, "debug", false).unwrap();
        assert!(root.join("build/debug/libcore.so").is_file());

        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert!(output.status.success(), "rpath missing? stderr: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
    }

    #[test]
    fn compile_error_fails_build() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#,
        );
        write(root, "src/bad.cpp", "this is not C++");

        let err = cmd_build(root, None, "debug", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("CXX src/bad.cpp failed"), "got: {err}");
    }

    #[test]
    fn unknown_profile_lists_available() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#,
        );
        write(root, "src/main.cpp", "int main(){}");

        let err = cmd_build(root, None, "nightly", false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown profile `nightly`"), "got: {err}");
        assert!(err.contains("debug, release"), "got: {err}");
    }

    #[test]
    fn incremental_build_scenarios() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]
includes = ["include"]

[target.core]
type = "static"
sources = ["lib/**.cpp"]
includes = ["include"]
"#,
        );
        write(
            root,
            "include/shared.h",
            "#pragma once\n#define VALUE 42\n",
        );
        write(
            root,
            "src/main.cpp",
            r#"#include <cstdio>
#include "shared.h"
int main() { std::printf("%d\n", VALUE); return 0; }
"#,
        );
        write(
            root,
            "lib/core.cpp",
            r#"#include "shared.h"
int value() { return VALUE; }
"#,
        );

        // 1. first build: everything runs
        let first = cmd_build(root, None, "debug", false).unwrap();
        assert_eq!(first.rebuilt, 4, "main, core, ar, link");

        // 2. no changes: everything reused
        let second = cmd_build(root, None, "debug", false).unwrap();
        assert_eq!((second.rebuilt, second.reused), (0, 4));

        // 3. touch (same content): still reused
        let text = std::fs::read_to_string(root.join("src/main.cpp")).unwrap();
        std::fs::write(root.join("src/main.cpp"), text).unwrap();
        let third = cmd_build(root, None, "debug", false).unwrap();
        assert_eq!(third.rebuilt, 0);

        // 4. header change: both compile units and both aggregates rerun
        let header = std::fs::read_to_string(root.join("include/shared.h")).unwrap();
        std::fs::write(root.join("include/shared.h"), header + "\n// changed\n").unwrap();
        let fourth = cmd_build(root, None, "debug", false).unwrap();
        assert_eq!(fourth.rebuilt, 4);

        // 5. single source change: that unit + link rerun; core and archive reused
        let main = std::fs::read_to_string(root.join("src/main.cpp")).unwrap();
        std::fs::write(root.join("src/main.cpp"), main + "\n// changed\n").unwrap();
        let fifth = cmd_build(root, None, "debug", false).unwrap();
        assert_eq!((fifth.rebuilt, fifth.reused), (2, 2));

        // output still correct after all the churn
        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
    }

    #[test]
    fn flag_change_forces_full_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#,
        );
        write(root, "src/main.cpp", "int main() { return 0; }");

        cmd_build(root, None, "debug", false).unwrap();
        // simulate a flag change by building under a different profile,
        // which has its own state and objects
        let summary = cmd_build(root, None, "release", false).unwrap();
        assert_eq!(summary.rebuilt, 2);
    }
}
