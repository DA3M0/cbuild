//! cbuild: a declarative, package-manager-free build system for C/C++ on Linux.

mod build;
mod cli;
mod config;
mod executor;
mod graph;
mod scan;
mod state;
mod toolchain;
mod util;

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Parser;

use cli::Command;

fn main() {
    let cli = cli::Cli::parse();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let cancelled = cancelled.clone();
        let _ = ctrlc::set_handler(move || {
            // First Ctrl-C: stop dispatching, let running jobs finish.
            // Second Ctrl-C: exit immediately.
            if cancelled.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::process::exit(130);
            }
        });
    }
    if let Err(err) = run(cli.command, &cancelled) {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn run(command: Command, cancelled: &std::sync::atomic::AtomicBool) -> Result<()> {
    match command {
        Command::Init => cmd_init(),
        Command::New { name } => cmd_new(&name),
        Command::Build {
            target,
            profile,
            verbose,
            jobs,
        } => {
            build::cmd_build(
                Path::new("."),
                target.as_deref(),
                &profile,
                verbose,
                jobs_value(jobs),
                cancelled,
            )?;
            Ok(())
        }
        Command::Run {
            target,
            profile,
            verbose,
            args,
            jobs,
        } => build::cmd_run(
            Path::new("."),
            target.as_deref(),
            &profile,
            &args,
            verbose,
            jobs_value(jobs),
            cancelled,
        ),
        Command::Test {
            profile,
            verbose,
            jobs,
        } => {
            let summary = build::cmd_test(
                Path::new("."),
                &profile,
                verbose,
                jobs_value(jobs),
                cancelled,
            )?;
            if summary.failed > 0 {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Compiledb { profile } => build::cmd_compiledb(Path::new("."), &profile),
        Command::Graph { dot } => build::cmd_graph(Path::new("."), dot),
        Command::Clean { profile, all } => build::cmd_clean(Path::new("."), &profile, all),
    }
}

fn jobs_value(jobs: Option<usize>) -> usize {
    jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    })
}

fn cmd_init() -> Result<()> {
    let manifest = Path::new("cbuild.toml");
    if manifest.exists() {
        bail!("cbuild.toml already exists in this directory");
    }

    let raw = std::env::current_dir()
        .context("failed to read current directory")?
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("app")
        .to_owned();
    let name = project_name_from(&raw);

    scaffold(Path::new("."), &name)?;
    println!("created new cbuild project in current directory");
    println!("next steps:");
    println!("  cbuild build");
    Ok(())
}

fn cmd_new(name: &str) -> Result<()> {
    let dir = Path::new(name);
    if dir.exists() {
        bail!("directory `{name}` already exists");
    }

    scaffold(dir, &project_name_from(name))?;
    println!("created new cbuild project `{name}` in {}/", dir.display());
    println!("next steps:");
    println!("  cd {name}");
    println!("  cbuild build");
    Ok(())
}

/// Write cbuild.toml + src/main.cpp into `dir` (created if needed).
fn scaffold(dir: &Path, name: &str) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    fs::write(dir.join("cbuild.toml"), initial_manifest(name))
        .with_context(|| format!("failed to write {}/cbuild.toml", dir.display()))?;
    fs::create_dir_all(dir.join("src")).context("failed to create src/")?;
    fs::write(dir.join("src/main.cpp"), INITIAL_MAIN)
        .with_context(|| format!("failed to write {}/src/main.cpp", dir.display()))?;
    Ok(())
}

fn project_name_from(raw: &str) -> String {
    let name: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() || name.chars().all(|c| c == '_') {
        "app".to_owned()
    } else {
        name
    }
}

fn initial_manifest(name: &str) -> String {
    format!(
        r#"[project]
name = "{name}"
version = "0.1.0"
default-target = "app"

[profile.debug]
cxx-standard = "c++17"
flags = ["-O0", "-g", "-Wall"]

[profile.release]
cxx-standard = "c++17"
flags = ["-O2", "-DNDEBUG"]

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#
    )
}

const INITIAL_MAIN: &str = r#"#include <cstdio>

int main() {
    std::puts("hello from cbuild");
    return 0;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaffold_creates_project_files() {
        let dir = tempfile::tempdir().unwrap();
        scaffold(dir.path(), "demo").unwrap();
        assert!(dir.path().join("cbuild.toml").is_file());
        assert!(dir.path().join("src/main.cpp").is_file());
        // manifest carries the project name
        let manifest = fs::read_to_string(dir.path().join("cbuild.toml")).unwrap();
        assert!(manifest.contains(r#"name = "demo""#));
    }
}
