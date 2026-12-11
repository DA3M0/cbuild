//! Compiler toolchain detection and command assembly (gcc/clang).
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::config::{Toolchain as ToolchainConfig, WarningLevel};
use crate::util::find_in_path;

/// Everything a compile command needs besides the source/object paths.
pub struct CompileInputs<'a> {
    pub std_flag: Option<&'a str>,
    pub profile_flags: &'a [String],
    pub warning_level: WarningLevel,
    pub includes: &'a [String],
    pub defines: &'a [String],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Gnu,
    Clang,
}

#[derive(Debug, Clone)]
pub struct Toolchain {
    pub cc: PathBuf,
    pub cxx: PathBuf,
    pub ar: PathBuf,
    /// Used to pick MSVC-specific flag handling (Step 9); GNU/Clang today.
    #[allow(dead_code)]
    pub family: Family,
    /// Salted into every toolchain-driven node key, so an in-place compiler
    /// upgrade invalidates the whole build.
    pub version: String,
}

impl Toolchain {
    pub fn detect(config: &ToolchainConfig) -> Result<Toolchain> {
        let cxx = pick(
            std::env::var_os("CXX")
                .as_ref()
                .and_then(|v| v.to_str())
                .map(str::to_owned)
                .or(config.cxx.clone()),
            ["c++", "g++", "clang++"],
        )
        .context("no C++ compiler found (tried $CXX, config toolchain.cxx, c++, g++, clang++)")?;
        let cc = pick(
            std::env::var_os("CC")
                .as_ref()
                .and_then(|v| v.to_str())
                .map(str::to_owned)
                .or(config.c.clone()),
            ["cc", "gcc", "clang"],
        )
        .context("no C compiler found (tried $CC, config toolchain.c, cc, gcc, clang)")?;
        let ar = pick(config.ar.clone(), ["ar"]).context("no archiver found (tried ar)")?;

        let (family, version) = probe_compiler(&cxx);

        Ok(Toolchain {
            cc,
            cxx,
            ar,
            family,
            version,
        })
    }

    pub fn warning_flags(level: WarningLevel) -> &'static [&'static str] {
        match level {
            WarningLevel::None => &[],
            WarningLevel::Basic => &["-Wall"],
            WarningLevel::Extra => &["-Wall", "-Wextra"],
            WarningLevel::Strict => &["-Wall", "-Wextra", "-Werror", "-pedantic"],
        }
    }

    /// Assemble the compile command arguments for one source file.
    pub fn compile_args(inputs: &CompileInputs, source: &Path, obj: &Path, dep_file: &Path) -> Vec<String> {
        let mut args = Vec::new();
        let push_unique = |args: &mut Vec<String>, flag: String| {
            if !args.contains(&flag) {
                args.push(flag);
            }
        };
        if let Some(flag) = inputs.std_flag {
            push_unique(&mut args, flag.to_owned());
        }
        for flag in inputs.profile_flags {
            push_unique(&mut args, flag.clone());
        }
        for flag in Self::warning_flags(inputs.warning_level) {
            push_unique(&mut args, flag.to_string());
        }
        for include in inputs.includes {
            args.push(format!("-I{include}"));
        }
        for define in inputs.defines {
            args.push(format!("-D{define}"));
        }
        args.push("-MMD".to_owned());
        args.push("-MF".to_owned());
        args.push(dep_file.display().to_string());
        args.push("-c".to_owned());
        args.push(source.display().to_string());
        args.push("-o".to_owned());
        args.push(obj.display().to_string());
        args
    }
}

fn pick(
    explicit: Option<String>,
    fallbacks: impl IntoIterator<Item = &'static str>,
) -> Option<PathBuf> {
    match explicit {
        Some(name) => find_in_path(&name),
        None => fallbacks.into_iter().find_map(find_in_path),
    }
}

fn probe_compiler(cxx: &PathBuf) -> (Family, String) {
    let Ok(output) = Command::new(cxx).arg("--version").output() else {
        return (Family::Gnu, String::new());
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim().lines().next().unwrap_or("").to_owned();
    let family = if text.to_lowercase().contains("clang") {
        Family::Clang
    } else {
        Family::Gnu
    };
    (family, text)
}
