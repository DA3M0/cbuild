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

    let name = project_name()?;

    fs::write(manifest, initial_manifest(&name))
        .with_context(|| format!("failed to write {}", manifest.display()))?;

    fs::create_dir_all("src").context("failed to create src/")?;
    fs::write(Path::new("src/main.cpp"), INITIAL_MAIN).context("failed to write src/main.cpp")?;

    println!("created new cbuild project `{name}`");
    println!("next steps:");
    println!("  cbuild build");
    return Ok(());

    fn project_name() -> Result<String> {
        let dir = std::env::current_dir().context("failed to read current directory")?;
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("app")
            .to_owned();
        let name: String = name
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
            return Ok("app".to_owned());
        }
        Ok(name)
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
