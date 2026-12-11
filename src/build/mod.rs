use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use globset::GlobBuilder;

use crate::config::{self, TargetDef};
use crate::executor::{self, Job};
use crate::toolchain;

pub fn cmd_build(
    root: &Path,
    target_arg: Option<&str>,
    profile_name: &str,
    verbose: bool,
) -> Result<()> {
    let resolved = config::load(root)?;
    let profile = resolved
        .profiles
        .get(profile_name)
        .with_context(|| {
            let available = resolved.profiles.keys().cloned().collect::<Vec<_>>().join(", ");
            format!("unknown profile `{profile_name}` (available: {available})")
        })?
        .clone();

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
            return Ok(());
        }
        TargetDef::Custom(_) => bail!("custom targets are not supported yet (Step 8)"),
    }
    let compile = def.compile().unwrap();

    let tc = toolchain::Toolchain::detect(&resolved.config.toolchain)
        .context("toolchain detection failed")?;

    let sources = expand_sources(root, &compile.sources)
        .with_context(|| format!("target `{target_name}`: failed to expand sources"))?;
    if sources.is_empty() {
        bail!("target `{target_name}` matched no source files");
    }

    let build_dir = root.join("build").join(profile_name);
    let obj_dir = build_dir.join("obj").join(&target_name);
    std::fs::create_dir_all(&obj_dir)
        .with_context(|| format!("failed to create {}", obj_dir.display()))?;

    let mut jobs = Vec::new();
    let mut objs = Vec::new();
    for source in &sources {
        let obj = obj_dir.join(source).with_extension("o");
        std::fs::create_dir_all(obj.parent().unwrap())?;

        let is_c = source.extension().is_some_and(|ext| ext == "c");
        let std_flag = if is_c {
            profile.c_standard.map(|s| s.flag())
        } else {
            profile.cxx_standard.map(|s| s.flag())
        };
        let program = if is_c {
            tc.cc.clone()
        } else {
            tc.cxx.clone()
        };

        let mut defines = profile.defines.clone();
        defines.extend(compile.defines.iter().cloned());

        let label = format!("{} {}", if is_c { "CC" } else { "CXX" }, source.display());
        jobs.push(Job {
            program,
            args: toolchain::Toolchain::compile_args(
                std_flag,
                &profile.flags,
                compile.warnings,
                &compile.includes,
                &defines,
                source,
                &obj,
            ),
            label,
            cwd: root.to_owned(),
        });
        objs.push(obj);
    }

    let output = build_dir.join(&target_name);
    let mut link_args: Vec<String> = objs.iter().map(|o| o.display().to_string()).collect();
    link_args.extend(profile.link_flags.iter().cloned());
    link_args.push("-o".to_owned());
    link_args.push(output.display().to_string());
    jobs.push(Job {
        program: tc.cxx.clone(),
        args: link_args,
        label: format!("LINK {}", output.display()),
        cwd: root.to_owned(),
    });

    executor::run_sequential(jobs, verbose)?;

    println!(
        "Built `{target_name}` ({} object(s), profile {profile_name})",
        objs.len()
    );
    Ok(())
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
            bail!("`cbuild run` requires an executable target, but `{target_name}` is {}", def.kind());
        }
    }

    cmd_build(root, target_arg, profile_name, verbose)?;

    let binary = root.join("build").join(profile_name);
    let binary = {
        let resolved = config::load(root)?;
        let target_name = resolve_target(&resolved, target_arg)?;
        binary.join(target_name)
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

fn resolve_target(resolved: &config::Resolved, target_arg: Option<&str>) -> Result<String> {
    match target_arg {
        Some(name) => Ok(name.to_owned()),
        None => Ok(resolved.default_target()?.to_owned()),
    }
}

/// Expand source patterns (relative to `root`) into a sorted, deduplicated
/// list of project-relative paths.
fn expand_sources(root: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files);

    let mut matchers = Vec::new();
    for pattern in patterns {
        let rewritten = rewrite_recursive(pattern);
        let glob = GlobBuilder::new(&rewritten)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid glob pattern `{pattern}`"))?
            .compile_matcher();
        matchers.push(glob);
    }

    let mut matched = BTreeSet::new();
    for file in files {
        let rel = file.strip_prefix(root).unwrap();
        if matchers.iter().any(|m| m.is_match(rel)) {
            matched.insert(rel.to_owned());
        }
    }
    Ok(matched.into_iter().collect())
}

/// Treat `**.ext` as `***/*/`.ext (recursive) — users write `src/**.cpp` to
/// mean "every .cpp under src", matching the init template.
fn rewrite_recursive(pattern: &str) -> String {
    if pattern.contains("**/") || !pattern.contains("**.") {
        pattern.to_owned()
    } else {
        pattern.replace("**.", "**/*.")
    }
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "build" || name == "target" {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if path.is_file() {
            out.push(path);
        }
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
    fn expand_sources_matches_recursive_glob() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.cpp", "int main(){}");
        write(dir.path(), "src/core/deep/nested.cpp", "");
        write(dir.path(), "include/only.h", "");
        write(dir.path(), "build/should/be/ignored.cpp", "");

        let sources = expand_sources(dir.path(), &["src/**.cpp".to_owned()]).unwrap();
        assert_eq!(
            sources,
            ["src/core/deep/nested.cpp", "src/main.cpp"]
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn expand_sources_supports_literal_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.cpp", "");
        write(dir.path(), "src/other.cpp", "");

        let sources = expand_sources(dir.path(), &["src/main.cpp".to_owned()]).unwrap();
        assert_eq!(sources, [PathBuf::from("src/main.cpp")]);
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
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello from cbuild");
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

        let err = cmd_build(root, None, "debug", false).unwrap_err().to_string();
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

        let err = cmd_build(root, None, "nightly", false).unwrap_err().to_string();
        assert!(err.contains("unknown profile `nightly`"), "got: {err}");
        assert!(err.contains("debug, release"), "got: {err}");
    }
}
