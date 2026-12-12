//! cbuild: a declarative, package-manager-free build system for C/C++ on Linux.

mod build;
mod cache;
mod cli;
mod cmake;
mod config;
mod executor;
mod graph;
mod makefile;
mod scan;
mod scan_project;
mod state;
mod toolchain;
mod update;
mod util;

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::Parser;

use crate::update::run_init;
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
        Command::Init { update, from_cmake, from_makefile, name } => {
            run_init(Path::new("."), update, from_cmake, from_makefile, name)?;
            Ok(())
        }
        Command::New { name } => cmd_new(&name),
        Command::Build {
            target,
            profile,
            verbose,
            jobs,
            cache,
            features,
        } => {
            build::cmd_build(
                Path::new("."),
                target.as_deref(),
                &profile,
                verbose,
                jobs_value(jobs),
                cancelled,
                cache,
                &features,
            )?;
            Ok(())
        }
        Command::Run {
            target,
            profile,
            verbose,
            args,
            jobs,
            cache,
            features,
        } => build::cmd_run(
            Path::new("."),
            target.as_deref(),
            &profile,
            &args,
            verbose,
            jobs_value(jobs),
            cancelled,
            cache,
            &features,
        ),
        Command::Test {
            profile,
            verbose,
            jobs,
            cache,
            features,
        } => {
            let summary = build::cmd_test(
                Path::new("."),
                &profile,
                verbose,
                jobs_value(jobs),
                cancelled,
                cache,
                &features,
            )?;
            if summary.failed > 0 {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Compiledb { profile } => build::cmd_compiledb(Path::new("."), &profile),
        Command::Graph { dot } => build::cmd_graph(Path::new("."), dot),
        Command::Install {
            profile,
            prefix,
            verbose,
            jobs,
            features,
        } => {
            build::cmd_install(
                Path::new("."),
                &profile,
                &prefix,
                verbose,
                jobs_value(jobs),
                cancelled,
                &features,
            )?;
            Ok(())
        }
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

fn cmd_new(name: &str) -> Result<()> {
    let dir = Path::new(name);
    if dir.exists() {
        bail!("directory `{name}` already exists");
    }

    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    // Use the scaffold logic from update module
    crate::update::run_init(dir, false, false, false, Some(name.to_owned()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use std::fs;

    #[test]
    fn cmd_new_creates_project() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("test_proj");
        cmd_new(project_dir.to_str().unwrap()).unwrap();
        assert!(project_dir.join("cbuild.toml").is_file());
        assert!(project_dir.join("src/main.cpp").is_file());
    }
}
