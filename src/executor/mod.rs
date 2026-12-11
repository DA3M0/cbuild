use std::path::PathBuf;
use std::process::Command;

use anyhow::{Result, bail};

#[derive(Debug, Clone)]
pub struct Job {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Human-readable action line shown while the job runs.
    pub label: String,
    /// Working directory for the command (the project root).
    pub cwd: PathBuf,
}

/// Run jobs one at a time, streaming the child's output to our own stdio.
pub fn run_sequential(jobs: impl IntoIterator<Item = Job>, verbose: bool) -> Result<()> {
    for job in jobs {
        if verbose {
            println!("  $ {} {}", job.program.display(), job.args.join(" "));
        } else {
            println!("  {}", job.label);
        }

        let status = Command::new(&job.program)
            .args(&job.args)
            .current_dir(&job.cwd)
            .status()
            .map_err(|err| anyhow::anyhow!("failed to spawn `{}`: {err}", job.program.display()))?;

        if !status.success() {
            bail!("{} failed with {status}", job.label);
        }
    }
    Ok(())
}
