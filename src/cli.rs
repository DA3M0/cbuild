use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "cbuild",
    version,
    about = "A declarative, package-manager-free build system for C/C++"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Initialize a new cbuild project in the current directory
    Init,
    /// Build a target (defaults to the project's default target)
    Build {
        /// Target name; omit to build the default target
        target: Option<String>,
        /// Build profile (e.g. debug, release)
        #[arg(short, long, default_value = "debug")]
        profile: String,
        /// Print full commands instead of short labels
        #[arg(short, long)]
        verbose: bool,
        /// Number of parallel jobs (defaults to CPU count)
        #[arg(short = 'j', long)]
        jobs: Option<usize>,
    },
    /// Build and run a target, passing extra arguments to it
    Run {
        /// Target name; omit to run the default target
        target: Option<String>,
        /// Build profile (e.g. debug, release)
        #[arg(short, long, default_value = "debug")]
        profile: String,
        /// Print full commands instead of short labels
        #[arg(short, long)]
        verbose: bool,
        /// Arguments forwarded to the built executable (after --)
        #[arg(last = true)]
        args: Vec<String>,
        /// Number of parallel jobs (defaults to CPU count)
        #[arg(short = 'j', long)]
        jobs: Option<usize>,
    },
    /// Build and run all targets marked test = true
    Test,
    /// Generate compile_commands.json for editor tooling
    Compiledb,
    /// Print the target dependency graph
    Graph {
        /// Emit a Graphviz DOT graph instead of plain text
        #[arg(long)]
        dot: bool,
    },
    /// Remove build outputs
    Clean {
        /// Remove all profiles, not just the active one
        #[arg(long)]
        all: bool,
    },
}
