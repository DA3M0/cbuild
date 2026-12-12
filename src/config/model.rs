//! Typed view of `cbuild.toml`. Field names follow the TOML spelling
//! (kebab-case); unknown keys are rejected to catch typos.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    #[serde(default)]
    pub project: Project,
    #[serde(default)]
    pub toolchain: Toolchain,
    #[serde(default)]
    pub profile: BTreeMap<String, Profile>,
    #[serde(default)]
    pub target: BTreeMap<String, TargetDef>,
    #[serde(default)]
    pub cache: Cache,
    #[serde(default)]
    pub workspace: Option<Workspace>,
}

/// Multi-package workspace: members each have their own cbuild.toml with
/// their own targets; cross-package dependencies use `package/target`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Workspace {
    /// Member directories, relative to the workspace root.
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Project {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub default_target: Option<String>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: default_version(),
            default_target: None,
        }
    }
}

fn default_version() -> String {
    "0.1.0".to_owned()
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Toolchain {
    pub c: Option<String>,
    pub cxx: Option<String>,
    pub ar: Option<String>,
    pub linker: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Profile {
    #[serde(default)]
    pub c_standard: Option<CStandard>,
    #[serde(default)]
    pub cxx_standard: Option<CxxStandard>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub link_flags: Vec<String>,
    #[serde(default)]
    pub defines: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CStandard {
    C99,
    C11,
    C17,
    C23,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename = "lowercase")]
pub enum CxxStandard {
    #[serde(rename = "c++98")]
    Cxx98,
    #[serde(rename = "c++11")]
    Cxx11,
    #[serde(rename = "c++14")]
    Cxx14,
    #[serde(rename = "c++17")]
    Cxx17,
    #[serde(rename = "c++20")]
    Cxx20,
    #[serde(rename = "c++23")]
    Cxx23,
    #[serde(rename = "c++26")]
    Cxx26,
}

impl CStandard {
    pub fn flag(self) -> &'static str {
        match self {
            CStandard::C99 => "-std=c99",
            CStandard::C11 => "-std=c11",
            CStandard::C17 => "-std=c17",
            CStandard::C23 => "-std=c23",
        }
    }
}

impl CxxStandard {
    pub fn flag(self) -> &'static str {
        match self {
            CxxStandard::Cxx98 => "-std=c++98",
            CxxStandard::Cxx11 => "-std=c++11",
            CxxStandard::Cxx14 => "-std=c++14",
            CxxStandard::Cxx17 => "-std=c++17",
            CxxStandard::Cxx20 => "-std=c++20",
            CxxStandard::Cxx23 => "-std=c++23",
            CxxStandard::Cxx26 => "-std=c++26",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WarningLevel {
    None,
    #[default]
    Basic,
    Extra,
    Strict,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TargetDef {
    Executable(CompileTarget),
    Static(CompileTarget),
    Shared(CompileTarget),
    Interface(CompileTarget),
    Custom(CustomTarget),
}

impl TargetDef {
    pub fn kind(&self) -> &'static str {
        match self {
            TargetDef::Executable(_) => "executable",
            TargetDef::Static(_) => "static",
            TargetDef::Shared(_) => "shared",
            TargetDef::Interface(_) => "interface",
            TargetDef::Custom(_) => "custom",
        }
    }

    pub fn compile(&self) -> Option<&CompileTarget> {
        match self {
            TargetDef::Executable(t)
            | TargetDef::Static(t)
            | TargetDef::Shared(t)
            | TargetDef::Interface(t) => Some(t),
            TargetDef::Custom(_) => None,
        }
    }

    pub fn custom(&self) -> Option<&CustomTarget> {
        match self {
            TargetDef::Custom(c) => Some(c),
            _ => None,
        }
    }

    /// Targets this target depends on, regardless of kind.
    pub fn deps(&self) -> &[String] {
        match self {
            TargetDef::Executable(t)
            | TargetDef::Static(t)
            | TargetDef::Shared(t)
            | TargetDef::Interface(t) => &t.deps,
            TargetDef::Custom(c) => &c.deps,
        }
    }

    pub fn test(&self) -> bool {
        match self {
            TargetDef::Executable(t) | TargetDef::Static(t) | TargetDef::Shared(t) => t.test,
            TargetDef::Interface(_) | TargetDef::Custom(_) => false,
        }
    }

    /// Platform tokens gating this target's inclusion.
    pub fn platforms(&self) -> &[String] {
        match self {
            TargetDef::Executable(t)
            | TargetDef::Static(t)
            | TargetDef::Shared(t)
            | TargetDef::Interface(t) => &t.platforms,
            TargetDef::Custom(c) => &c.platforms,
        }
    }

    /// Mutable access to this target's dependency list.
    pub fn deps_mut(&mut self) -> &mut Vec<String> {
        match self {
            TargetDef::Executable(t)
            | TargetDef::Static(t)
            | TargetDef::Shared(t)
            | TargetDef::Interface(t) => &mut t.deps,
            TargetDef::Custom(c) => &mut c.deps,
        }
    }

    /// Feature gates for this target's inclusion.
    pub fn features(&self) -> &[String] {
        match self {
            TargetDef::Executable(t)
            | TargetDef::Static(t)
            | TargetDef::Shared(t)
            | TargetDef::Interface(t) => &t.features,
            TargetDef::Custom(c) => &c.features,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CompileTarget {
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub includes: Vec<String>,
    #[serde(default)]
    pub defines: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub warnings: WarningLevel,
    #[serde(default)]
    pub test: bool,
    /// ABI version suffix for shared libraries (e.g. "1" produces
    /// lib<name>.so.1 with soname lib<name>.so.1 and a dev symlink).
    #[serde(default)]
    pub abi_version: Option<String>,
    /// Language standard override; wins over the profile's setting.
    #[serde(default)]
    pub c_standard: Option<CStandard>,
    #[serde(default)]
    pub cxx_standard: Option<CxxStandard>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub link_flags: Vec<String>,
    /// Library search paths, emitted as `-L` before `links`.
    #[serde(default)]
    pub link_dirs: Vec<String>,
    /// Includes used by this target's own compilation but NOT propagated
    /// to dependents.
    #[serde(default)]
    pub private_includes: Vec<String>,
    /// Defines used by this target's own compilation but NOT propagated.
    #[serde(default)]
    pub private_defines: Vec<String>,
    /// Libraries linked into this target but not propagated: on executables
    /// and shared libraries they end at this target's link step; on static
    /// libraries they are still required by the final link (mirrors CMake's
    /// LINK_ONLY behavior for static archives).
    #[serde(default)]
    pub private_links: Vec<String>,
    /// Install this target's artifacts with `cbuild install`.
    #[serde(default)]
    pub install: bool,
    /// Header directories to install under `<prefix>/include` (relative
    /// structure preserved).
    #[serde(default)]
    pub install_headers: Vec<String>,
    /// Per-profile overrides, applied only when that profile is built.
    #[serde(default)]
    pub profile: BTreeMap<String, ProfileOverride>,
    /// Per-source-file overrides (vendored code, hot spots).
    #[serde(default)]
    pub overrides: Vec<SourceOverride>,    /// Platform tokens for conditional inclusion ("linux", "unix", "all").
    /// The target participates only if every token matches the current OS.
    #[serde(default)]
    pub platforms: Vec<String>,
    /// Feature gates: the target participates only if every listed feature
    /// is enabled via `cbuild build --features a,b`.
    #[serde(default)]
    pub features: Vec<String>,
}

/// Profile-scoped additions for one target; appended after the profile's
/// own values, never replacing them.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProfileOverride {
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub link_flags: Vec<String>,
    #[serde(default)]
    pub defines: Vec<String>,
    #[serde(default)]
    pub c_standard: Option<CStandard>,
    #[serde(default)]
    pub cxx_standard: Option<CxxStandard>,
}

/// Per-source overrides: glob-matched compile units get extra flags/defines
/// and optionally a different warnings level / language standard.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct SourceOverride {
    /// Glob patterns (supports `!` exclusions) matched against the
    /// project-relative source path.
    pub sources: Vec<String>,
    #[serde(default)]
    pub flags: Vec<String>,
    #[serde(default)]
    pub defines: Vec<String>,
    #[serde(default)]
    pub warnings: Option<WarningLevel>,
    #[serde(default)]
    pub c_standard: Option<CStandard>,
    #[serde(default)]
    pub cxx_standard: Option<CxxStandard>,
}

/// Local artifact cache: compile outputs are stored keyed by their node
/// fingerprint so rebuilds after profile switches or branch changes can
/// reuse them without invoking the compiler.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Cache {
    #[serde(default)]
    pub enabled: bool,
    /// Cache directory. `~` expands to the home directory; empty resolves
    /// to `$XDG_CACHE_HOME/cbuild` or `~/.cache/cbuild`.
    #[serde(default)]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CustomTarget {
    pub command: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub deps: Vec<String>,
    /// Public include dirs for generated headers, propagated to dependents.
    #[serde(default)]
    pub includes: Vec<String>,
    #[serde(default)]
    pub defines: Vec<String>,
    /// Working directory for the command, relative to the project root
    /// (defaults to the project root).
    #[serde(default)]
    pub work_dir: Option<String>,
    /// Platform tokens for conditional inclusion (see CompileTarget).
    #[serde(default)]
    pub platforms: Vec<String>,
    /// Feature gates for conditional inclusion (see CompileTarget).
    #[serde(default)]
    pub features: Vec<String>,
}
