//! Raw process execution for a single job, with output captured and
//! emitted atomically so parallel jobs never interleave on the terminal.
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use anyhow::{Result, bail};

/// Serializes terminal output across worker threads so one node's compiler
/// output never interleaves with another's.
static OUTPUT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct Job {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Human-readable action line shown while the job runs.
    pub label: String,
    /// Working directory for the command (the project root).
    pub cwd: PathBuf,
}

/// Run one job with its output captured and emitted atomically after
/// completion, so parallel jobs never interleave on the terminal.
pub fn run_job(job: &Job, verbose: bool) -> Result<()> {
    {
        let _guard = OUTPUT_LOCK.lock().unwrap();
        if verbose {
            println!("  $ {} {}", job.program.display(), job.args.join(" "));
        } else {
            println!("  {}", job.label);
        }
    }

    let output = Command::new(&job.program)
        .args(&job.args)
        .current_dir(&job.cwd)
        .output()
        .map_err(|err| anyhow::anyhow!("failed to spawn `{}`: {err}", job.program.display()))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let status = output.status;

    let _guard = OUTPUT_LOCK.lock().unwrap();
    if !stdout.is_empty() {
        print!("{stdout}");
    }
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
    std::io::stdout().flush().ok();

    if !status.success() {
        bail!("{} failed with {status}", job.label);
    }
    Ok(())
}
