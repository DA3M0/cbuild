//! Build orchestration: resolves configuration into a `graph::Plan` and
//! drives execution; also hosts the `test`/`compiledb`/`clean` commands.
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::{self, Resolved, TargetDef};
mod schedule;

use crate::graph;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildSummary {
    pub rebuilt: usize,
    pub reused: usize,
    pub cached: usize,
}

/// Build one target: plan the DAG, run it, update fingerprint state.
#[allow(clippy::too_many_arguments)]
pub fn cmd_build(
    root: &Path,
    target_arg: Option<&str>,
    profile_name: &str,
    verbose: bool,
    jobs: usize,
    cancel: &std::sync::atomic::AtomicBool,
    cache_flag: bool,
    features: &[String],
) -> Result<BuildSummary> {
    let resolved = config::load_with_features(root, features)?;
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
            return Ok(BuildSummary {
                rebuilt: 0,
                reused: 0,
                cached: 0,
            });
        }
        TargetDef::Custom(_) => {}
    }

    let tc = crate::toolchain::Toolchain::detect(&resolved.config.toolchain)
        .context("toolchain detection failed")?;

    let plan = graph::plan(&resolved, root, profile_name, &profile, &tc, &target_name)?;
    for dir in &plan.dirs {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    for node in &plan.nodes {
        if let Some(output) = &node.output
            && let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create {}", parent.display()))?;
            }
    }

    let state_dir = root.join("build").join(profile_name).join(".cbuild");
    std::fs::create_dir_all(&state_dir)?;
    let state = crate::state::State::open(&state_dir.join("state"))?;

    // Cache: CLI flag or [cache] in cbuild.toml enables it.
    let cache_enabled = cache_flag || resolved.config.cache.enabled;
    let cache_dir = if cache_enabled {
        crate::cache::resolve_dir(resolved.config.cache.dir.as_deref())
    } else {
        None
    };

    let summary = schedule::run_dag(root, &plan, &state, jobs, verbose, cancel, cache_dir.as_deref())?;

    println!(
        "Built `{}` ({} rebuilt, {} reused{}, profile {profile_name})",
        plan.target,
        summary.rebuilt,
        summary.reused,
        if summary.cached > 0 {
            format!(", {} from cache", summary.cached)
        } else {
            String::new()
        }
    );
    Ok(summary)
}

/// Build and run an executable target, forwarding arguments after `--`.
#[allow(clippy::too_many_arguments)]
pub fn cmd_run(
    root: &Path,
    target_arg: Option<&str>,
    profile_name: &str,
    args: &[String],
    verbose: bool,
    jobs: usize,
    cancel: &std::sync::atomic::AtomicBool,
    cache_flag: bool,
    features: &[String],
) -> Result<()> {
    {
        let resolved = config::load_with_features(root, features)?;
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

    cmd_build(root, target_arg, profile_name, verbose, jobs, cancel, cache_flag, features)?;

    let binary = {
        let resolved = config::load(root)?;
        let target_name = resolve_target(&resolved, target_arg)?;
        root.join("build").join(profile_name).join(target_name)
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
        // Without a resolvable default target, print every target's tree.
        match resolved.default_target() {
            Ok(root_target) => {
                println!("{root_target} [{}]", resolved.config.target[root_target].kind());
                let mut out = String::new();
                tree(&resolved, root_target, "", &mut out);
                print!("{out}");
            }
            Err(_) => {
                for name in resolved.config.target.keys() {
                    println!("{name} [{}]", resolved.config.target[name].kind());
                    let mut out = String::new();
                    tree(&resolved, name, "", &mut out);
                    print!("{out}");
                }
            }
        }
    }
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

fn resolve_profile<'a>(resolved: &'a Resolved, profile_name: &str) -> Result<&'a config::Profile> {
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


/// Build every target marked `install = true` and copy its artifacts into
/// the prefix: executables to `<prefix>/bin`, static/shared libraries to
/// `<prefix>/lib` (ABI-versioned names and dev symlinks preserved), and
/// declared header directories to `<prefix>/include`.
pub fn cmd_install(
    root: &Path,
    profile_name: &str,
    prefix: &str,
    verbose: bool,
    jobs: usize,
    cancel: &std::sync::atomic::AtomicBool,
    features: &[String],
) -> Result<()> {
    let resolved = config::load_with_features(root, features)?;
    resolve_profile(&resolved, profile_name)?;

    let installable: Vec<String> = resolved
        .config
        .target
        .iter()
        .filter(|(_, def)| {
            def.compile()
                .is_some_and(|c| c.install || !c.install_headers.is_empty())
        })
        .map(|(name, _)| name.clone())
        .collect();

    if installable.is_empty() {
        println!("no installable targets (mark targets with `install = true`)");
        return Ok(());
    }

    let prefix_path = PathBuf::from(prefix);
    let bin_dir = prefix_path.join("bin");
    let lib_dir = prefix_path.join("lib");
    let include_dir = prefix_path.join("include");
    for dir in [&bin_dir, &lib_dir, &include_dir] {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }

    for name in &installable {
        cmd_build(root, Some(name), profile_name, verbose, jobs, cancel, false, features)?;
    }

    for name in &installable {
        let def = &resolved.config.target[name];
        let Some(compile) = def.compile() else { continue };
        let build_dir = root.join("build").join(profile_name);

        match def {
            TargetDef::Executable(_) => {
                let src = build_dir.join(name);
                let dst = bin_dir.join(name);
                copy_artifact(&src, &dst)?;
                println!("installed {dst:?}");
            }
            TargetDef::Static(_) => {
                let src = build_dir.join(format!("lib{name}.a"));
                let dst = lib_dir.join(format!("lib{name}.a"));
                copy_artifact(&src, &dst)?;
                println!("installed {dst:?}");
            }
            TargetDef::Shared(t) => {
                let versioned = match &t.abi_version {
                    Some(abi) => format!("lib{name}.so.{abi}"),
                    None => format!("lib{name}.so"),
                };
                let src = build_dir.join(&versioned);
                let dst = lib_dir.join(&versioned);
                copy_artifact(&src, &dst)?;
                println!("installed {dst:?}");
                if t.abi_version.is_some() {
                    let dev = lib_dir.join(format!("lib{name}.so"));
                    // relative symlink target: the versioned file sits alongside
                    reinstall_symlink(&versioned, &dev)?;
                    println!("installed {dev:?} -> {versioned}");
                }
            }
            TargetDef::Interface(_) | TargetDef::Custom(_) => {}
        }

        for header_dir in &compile.install_headers {
            let src_root = root.join(header_dir);
            copy_tree(&src_root, &include_dir)?;
            println!("installed headers {header_dir:?} -> {include_dir:?}");
        }
    }

    println!(
        "installed {} target(s) to {}",
        installable.len(),
        prefix_path.display()
    );
    Ok(())
}

/// Copy a file only when the source is newer (or destination missing).
fn copy_artifact(src: &Path, dst: &Path) -> Result<()> {
    let do_copy = match std::fs::metadata(dst) {
        Ok(dst_meta) => {
            let src_meta = std::fs::metadata(src)
                .with_context(|| format!("failed to read {}", src.display()))?;
            let src_time = src_meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            let dst_time = dst_meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            src_time > dst_time
        }
        Err(_) => true,
    };
    if do_copy {
        std::fs::copy(src, dst)
            .with_context(|| format!("failed to copy {} -> {}", src.display(), dst.display()))?;
    }
    Ok(())
}

/// Create (or replace) a symlink pointing at `target_name` (relative, same
/// directory as `link`).
fn reinstall_symlink(target_name: &str, link: &Path) -> Result<()> {
    let _ = std::fs::remove_file(link);
    #[cfg(unix)]
    std::os::unix::fs::symlink(target_name, link)
        .with_context(|| format!("failed to symlink {}", link.display()))?;
    Ok(())
}

/// Recursively copy `dir`'s files into `dst_root`, preserving structure.
fn copy_tree(dir: &Path, dst_root: &Path) -> Result<()> {
    for entry in walk(dir)? {
        let rel_path = entry.strip_prefix(dir).unwrap();
        let dst = dst_root.join(rel_path);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        copy_artifact(&entry, &dst)?;
    }
    Ok(())
}

/// Collect all files under `dir` recursively.
fn walk(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    fn visit(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in std::fs::read_dir(dir)
            .with_context(|| format!("failed to read {}", dir.display()))?
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                visit(&path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    visit(dir, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn build(root: &Path, target: Option<&str>, profile: &str) -> anyhow::Result<BuildSummary> {
        cmd_build(
            root,
            target,
            profile,
            false,
            4,
            &std::sync::atomic::AtomicBool::new(false),
            false,
            &[],
        )
    }

    fn write(root: &Path, rel: &str, content: impl AsRef<str>) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content.as_ref()).unwrap();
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

        build(root, None, "debug").unwrap();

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

        build(root, None, "debug").unwrap();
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

        build(root, None, "debug").unwrap();
        assert!(root.join("build/debug/libcore.so").is_file());

        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert!(
            output.status.success(),
            "rpath missing? stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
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

        let err = build(root, None, "debug").unwrap_err().to_string();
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

        let err = build(root, None, "nightly").unwrap_err().to_string();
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
        write(root, "include/shared.h", "#pragma once\n#define VALUE 42\n");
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
        let first = build(root, None, "debug").unwrap();
        assert_eq!(first.rebuilt, 4, "main, core, ar, link");

        // 2. no changes: everything reused
        let second = build(root, None, "debug").unwrap();
        assert_eq!((second.rebuilt, second.reused), (0, 4));

        // 3. touch (same content): still reused
        let text = std::fs::read_to_string(root.join("src/main.cpp")).unwrap();
        std::fs::write(root.join("src/main.cpp"), text).unwrap();
        let third = build(root, None, "debug").unwrap();
        assert_eq!(third.rebuilt, 0);

        // 4. header change: both compile units and both aggregates rerun
        let header = std::fs::read_to_string(root.join("include/shared.h")).unwrap();
        std::fs::write(root.join("include/shared.h"), header + "\n// changed\n").unwrap();
        let fourth = build(root, None, "debug").unwrap();
        assert_eq!(fourth.rebuilt, 4);

        // 5. single source change: that unit + link rerun; core and archive reused
        let main = std::fs::read_to_string(root.join("src/main.cpp")).unwrap();
        std::fs::write(root.join("src/main.cpp"), main + "\n// changed\n").unwrap();
        let fifth = build(root, None, "debug").unwrap();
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

        build(root, None, "debug").unwrap();
        // simulate a flag change by building under a different profile,
        // which has its own state and objects
        let summary = build(root, None, "release").unwrap();
        assert_eq!(summary.rebuilt, 2);
    }

    #[test]
    fn parallel_build_many_units() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manifest = String::from(
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["units"]
includes = ["include"]

[target.units]
type = "static"
sources = ["lib/**.cpp"]
includes = ["include"]
"#,
        );
        write(root, "cbuild.toml", manifest);
        write(
            root,
            "include/values.h",
            "#pragma once\nint value(int i);\n",
        );
        let mut main_src = String::from("#include <cstdio>\n#include \"values.h\"\nint main() {");
        for i in 0..8 {
            write(
                root,
                &format!("lib/u{i}.cpp"),
                &format!("#include \"values.h\"\nint value(int /*{i}*/ i) {{ return i; }}\n"),
            );
            write(root, &format!("lib/fill{i}.cpp"), "// independent unit\n");
            main_src += &format!("std::printf(\"%d\\n\", value({i}));");
        }
        main_src += "return 0; }\n";
        write(root, "src/main.cpp", &main_src);

        let first = build(root, None, "debug").unwrap();
        // 8 units + 8 fillers + main + archive + link
        assert_eq!(first.rebuilt, 19);

        let second = build(root, None, "debug").unwrap();
        assert_eq!((second.rebuilt, second.reused), (0, 19));

        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert!(output.status.success());
    }

    #[test]
    fn compiledb_covers_all_targets_with_flags() {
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
cxx-standard = "c++20"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "static"
sources = ["lib/**.cpp"]
"#,
        );
        write(root, "src/main.cpp", "");
        write(root, "lib/core.cpp", "");

        cmd_compiledb(root, "debug").unwrap();
        let text = fs::read_to_string(root.join("compile_commands.json")).unwrap();
        let entries: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
        assert_eq!(entries.len(), 2);

        let main = entries
            .iter()
            .find(|e| e["file"] == "src/main.cpp")
            .unwrap();
        assert_eq!(main["arguments"][0].as_str().unwrap(), "/usr/bin/c++");
        assert!(
            main["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a.as_str() == Some("-std=c++20"))
        );
        let directory = main["directory"].as_str().unwrap();
        assert!(directory.starts_with('/'), "directory must be absolute");

        // sorted by file
        let files: Vec<&str> = entries
            .iter()
            .map(|e| e["file"].as_str().unwrap())
            .collect();
        assert_eq!(files, ["lib/core.cpp", "src/main.cpp"]);
    }

    #[test]
    fn test_command_runs_test_targets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"

[target.ok_test]
type = "executable"
sources = ["ok/**.cpp"]
test = true

[target.nontest]
type = "executable"
sources = ["plain/**.cpp"]
"#,
        );
        write(root, "ok/pass.cpp", "int main() { return 0; }\n");
        write(root, "plain/plain.cpp", "int main() { return 0; }\n");

        let summary = cmd_test(
            root,
            "debug",
            false,
            4,
            &std::sync::atomic::AtomicBool::new(false),
            false,
            &[],
        )
        .unwrap();
        assert_eq!((summary.passed, summary.failed), (1, 0));
    }

    #[test]
    fn test_command_reports_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"

[target.bad_test]
type = "executable"
sources = ["bad/**.cpp"]
test = true
"#,
        );
        write(root, "bad/fail.cpp", "int main() { return 3; }\n");

        let summary = cmd_test(
            root,
            "debug",
            false,
            4,
            &std::sync::atomic::AtomicBool::new(false),
            false,
            &[],
        )
        .unwrap();
        assert_eq!((summary.passed, summary.failed), (0, 1));
    }

    #[test]
    fn clean_removes_profile_and_all() {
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
        write(root, "src/main.cpp", "int main() { return 0; }\n");
        build(root, None, "debug").unwrap();
        assert!(root.join("build/debug/app").is_file());

        cmd_clean(root, "debug", false).unwrap();
        assert!(!root.join("build/debug").exists());

        build(root, None, "release").unwrap();
        assert!(root.join("build/release/app").is_file());
        cmd_clean(root, "debug", true).unwrap();
        assert!(!root.join("build").exists());
    }
    #[test]
    fn custom_target_codegen_end_to_end() {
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
deps = ["gen1"]
includes = ["include"]

[target.gen1]
type = "custom"
command = ["sh", "tools/gen.sh"]
inputs = ["tools/gen.sh"]
outputs = ["gen/gen.cpp", "gen/gen.h"]
includes = ["gen"]
"#,
        );
        write(
            root,
            "tools/gen.sh",
            "mkdir -p gen\nprintf 'int gen() { return 7; }\\n' > gen/gen.cpp\nprintf '#pragma once\\nint gen();\\n' > gen/gen.h\n",
        );
        write(
            root,
            "src/main.cpp",
            "#include <cstdio>\n#include \"gen.h\"\nint main() { std::printf(\"%d\\n\", gen()); return 0; }\n",
        );

        // first build: generation, two compiles, link
        let first = build(root, None, "debug").unwrap();
        assert_eq!(first.rebuilt, 4);

        // second build: nothing to do
        let second = build(root, None, "debug").unwrap();
        assert_eq!((second.rebuilt, second.reused), (0, 4));

        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "7");

        // generator script change: regen + recompile generated unit + relink
        let script = fs::read_to_string(root.join("tools/gen.sh")).unwrap();
        fs::write(
            root.join("tools/gen.sh"),
            script.replace("return 7", "return 11"),
        )
        .unwrap();
        let third = build(root, None, "debug").unwrap();
        assert_eq!((third.rebuilt, third.reused), (3, 1));

        let output = Command::new(root.join("build/debug/app")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "11");
    }

    #[test]
    fn custom_target_missing_program_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"

[target.gen]
type = "custom"
command = ["definitely-not-a-real-tool-xyz"]
outputs = ["out.txt"]
"#,
        );
        let err = build(root, Some("gen"), "debug").unwrap_err().to_string();
        assert!(
            err.contains("definitely-not-a-real-tool-xyz"),
            "got: {err}"
        );
    }

    #[test]
    fn custom_target_missing_outputs_rerun() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"

[target.gen]
type = "custom"
command = ["touch", "out.txt"]
outputs = ["out.txt"]
"#,
        );
        build(root, Some("gen"), "debug").unwrap();
        // delete the output behind cbuild's back: must regenerate
        fs::remove_file(root.join("out.txt")).unwrap();
        let summary = build(root, Some("gen"), "debug").unwrap();
        assert_eq!(summary.rebuilt, 1);
    }

    #[test]
    fn deleted_artifact_forces_rebuild() {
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
        write(root, "src/main.cpp", "int main() { return 0; }\n");
        build(root, None, "debug").unwrap();

        // delete the object behind cbuild's back
        let obj = root.join("build/debug/obj/app/src/main.cpp.o");
        assert!(obj.is_file());
        fs::remove_file(&obj).unwrap();
        let summary = build(root, None, "debug").unwrap();
        // the obj reruns; the link may legitimately stay if the binary is
        // still present and its input fingerprints are unchanged
        assert!(summary.rebuilt >= 1, "obj must rerun: {summary:?}");
        assert!(obj.is_file(), "obj must be restored");
        assert!(root.join("build/debug/app").is_file());

        // delete only the binary
        fs::remove_file(root.join("build/debug/app")).unwrap();
        let summary = build(root, None, "debug").unwrap();
        assert_eq!((summary.rebuilt, summary.reused), (1, 1));
        assert!(root.join("build/debug/app").is_file());
    }

    #[test]
    fn install_copies_binaries_and_headers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let prefix = root.join("prefix");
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
install = true

[target.core]
type = "static"
sources = ["lib/**.cpp"]
install = true
install-headers = ["include"]
"#);
    write(root, "src/main.cpp", "int main() { return 0; }\n");
    write(root, "lib/core.cpp", "int core() { return 1; }\n");
    write(root, "include/core.h", "#pragma once\n");

    cmd_install(root, "debug", prefix.to_str().unwrap(), false, 4,
        &std::sync::atomic::AtomicBool::new(false), &[]).unwrap();

    assert!(prefix.join("bin/app").is_file());
    assert!(prefix.join("lib/libcore.a").is_file());
    assert!(prefix.join("include/core.h").is_file());
    }

    #[test]
    fn cache_survives_build_dir_wipe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache_dir = root.join("cache");
    write(
        root,
        "cbuild.toml",
        r#"
[project]
name = "demo"
default-target = "app"

[cache]
enabled = true

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#);
    // patch cache dir via env-independent path: use relative dir
    let manifest = root.join("cbuild.toml");
    let text = fs::read_to_string(&manifest).unwrap().replace(
        "enabled = true",
        &format!("enabled = true\ndir = \"{}\"",
                 cache_dir.to_string_lossy().replace('\\', "\\")),
    );
    fs::write(&manifest, text).unwrap();
    write(root, "src/main.cpp", "int main() { return 0; }\n");

    let summary = build(root, None, "debug").unwrap();
    assert_eq!(summary.rebuilt, 2);
    assert_eq!(summary.cached, 0);

    // wipe the entire build dir: everything must come from cache
    fs::remove_dir_all(root.join("build")).unwrap();
    let summary = build(root, None, "debug").unwrap();
    assert_eq!(summary.rebuilt, 1, "only link reruns: {summary:?}");
    assert_eq!(summary.cached, 1, "object must come from cache");
    assert!(root.join("build/debug/app").is_file());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestSummary {
    pub passed: usize,
    pub failed: usize,
}

/// Build and run every executable target marked `test = true`.
pub fn cmd_test(
    root: &Path,
    profile_name: &str,
    verbose: bool,
    jobs: usize,
    cancel: &std::sync::atomic::AtomicBool,
    cache_flag: bool,
    features: &[String],
) -> Result<TestSummary> {
    let resolved = config::load_with_features(root, features)?;
    resolve_profile(&resolved, profile_name)?;

    let test_targets: Vec<String> = resolved
        .config
        .target
        .iter()
        .filter(|(_, def)| def.test())
        .map(|(name, _)| name.clone())
        .collect();

    let mut runnable = Vec::new();
    for name in &test_targets {
        let def = &resolved.config.target[name];
        if matches!(def, TargetDef::Executable(_)) {
            runnable.push(name.clone());
        } else {
            eprintln!(
                "warning: ignoring test target `{name}` (only executable targets can run as tests)"
            );
        }
    }
    if runnable.is_empty() {
        println!("no test targets (mark targets with `test = true`)");
        return Ok(TestSummary {
            passed: 0,
            failed: 0,
        });
    }

    let mut passed = 0;
    let mut failed = 0;
    for name in &runnable {
        cmd_build(root, Some(name), profile_name, verbose, jobs, cancel, cache_flag, features)?;
        let binary = root.join("build").join(profile_name).join(name);
        println!("     Running `{name}`");
        let status = Command::new(&binary)
            .current_dir(root)
            .status()
            .with_context(|| format!("failed to run {}", binary.display()))?;
        if status.success() {
            println!("test `{name}` ... ok");
            passed += 1;
        } else {
            println!("test `{name}` ... FAILED ({status})");
            failed += 1;
        }
    }

    if failed == 0 {
        println!("test result: ok. {passed} passed");
    } else {
        println!("test result: FAILED. {passed} passed; {failed} failed");
    }
    Ok(TestSummary { passed, failed })
}

/// Write `compile_commands.json` covering every compile target.
pub fn cmd_compiledb(root: &Path, profile_name: &str) -> Result<()> {
    let resolved = config::load(root)?;
    let profile = resolve_profile(&resolved, profile_name)?.clone();
    let tc = crate::toolchain::Toolchain::detect(&resolved.config.toolchain)
        .context("toolchain detection failed")?;
    let directory = root
        .canonicalize()
        .unwrap_or_else(|_| root.to_owned())
        .display()
        .to_string();

    let mut entries = Vec::new();
    let mut seen_keys = std::collections::BTreeSet::new();
    for name in resolved.config.target.keys() {
        if resolved.config.target[name].compile().is_none() {
            continue;
        }
        match graph::plan(&resolved, root, profile_name, &profile, &tc, name) {
            Ok(plan) => {
                for node in &plan.nodes {
                    if let Some(source) = &node.source
                        && seen_keys.insert(node.key.clone()) {
                            let mut arguments = vec![node.program.display().to_string()];
                            arguments.extend(node.args.iter().cloned());
                            entries.push(serde_json::json!({
                                "directory": directory,
                                "arguments": arguments,
                                "file": source.display().to_string(),
                            }));
                        }
                }
            }
            Err(err) => {
                eprintln!("warning: skipping `{name}` in compile_commands.json: {err}");
            }
        }
    }

    entries.sort_by(|a, b| {
        a["file"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["file"].as_str().unwrap_or_default())
    });

    let out = root.join("compile_commands.json");
    let file = std::fs::File::create(&out)
        .with_context(|| format!("failed to create {}", out.display()))?;
    serde_json::to_writer_pretty(file, &entries)
        .context("failed to write compile_commands.json")?;
    println!("Wrote {} ({} entries)", out.display(), entries.len());
    Ok(())
}

/// Remove build outputs for one profile, or all of them with `all`.
pub fn cmd_clean(root: &Path, profile_name: &str, all: bool) -> Result<()> {
    let target = if all {
        root.join("build")
    } else {
        root.join("build").join(profile_name)
    };
    if target.exists() {
        std::fs::remove_dir_all(&target)
            .with_context(|| format!("failed to remove {}", target.display()))?;
        println!("Cleaned {}", target.display());
    } else {
        println!("Nothing to clean ({})", target.display());
    }
    Ok(())
}
