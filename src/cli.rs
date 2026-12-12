//! Command-line surface: argument definitions for every subcommand.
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
    /// Initialize a new cbuild project in the current directory, or update existing configuration
    Init {
        /// Update existing cbuild.toml with current project structure
        #[arg(long)]
        update: bool,
        /// Import configuration from CMakeLists.txt
        #[arg(long)]
        from_cmake: bool,
        /// Import configuration from Makefile
        #[arg(long)]
        from_makefile: bool,
        /// Project name (defaults to directory name)
        #[arg(long)]
        name: Option<String>,
    },
    /// Create a new directory and scaffold a cbuild project in it
    New {
        /// Name of the project and its directory
        name: String,
    },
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
        /// Enable the local compile cache (or [cache] in cbuild.toml)
        #[arg(long)]
        cache: bool,
        /// Comma-separated feature gates for conditional targets
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,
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
        /// Enable the local compile cache (or [cache] in cbuild.toml)
        #[arg(long)]
        cache: bool,
        /// Comma-separated feature gates for conditional targets
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,
    },
    /// Build and run all executable targets marked test = true
    Test {
        /// Build profile used for the test targets
        #[arg(short, long, default_value = "debug")]
        profile: String,
        /// Print full commands instead of short labels
        #[arg(short, long)]
        verbose: bool,
        /// Number of parallel jobs (defaults to CPU count)
        #[arg(short = 'j', long)]
        jobs: Option<usize>,
        /// Enable the local compile cache (or [cache] in cbuild.toml)
        #[arg(long)]
        cache: bool,
        /// Comma-separated feature gates for conditional targets
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,
    },
    /// Generate compile_commands.json for editor tooling
    Compiledb {
        /// Profile whose flags end up in the database
        #[arg(short, long, default_value = "debug")]
        profile: String,
    },
    /// Print the target dependency graph
    Graph {
        /// Emit a Graphviz DOT graph instead of plain text
        #[arg(long)]
        dot: bool,
    },
    /// Install built targets into a prefix
    Install {
        /// Build profile used for the installed targets
        #[arg(short, long, default_value = "release")]
        profile: String,
        /// Installation prefix (binaries to <prefix>/bin, libraries to
        /// <prefix>/lib, headers to <prefix>/include)
        #[arg(long, default_value = "/usr/local")]
        prefix: String,
        /// Print full commands instead of short labels
        #[arg(short, long)]
        verbose: bool,
        /// Number of parallel jobs (defaults to CPU count)
        #[arg(short = 'j', long)]
        jobs: Option<usize>,
        /// Comma-separated feature gates for conditional targets
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,
    },
    /// Remove build outputs
    Clean {
        /// Which profile directory to remove
        #[arg(short, long, default_value = "debug")]
        profile: String,
        /// Remove the whole build directory, all profiles included
        #[arg(long)]
        all: bool,
    },
}
