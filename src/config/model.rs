use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Config {
    pub project: Project,
    #[serde(default)]
    pub toolchain: Toolchain,
    #[serde(default)]
    pub profile: BTreeMap<String, Profile>,
    #[serde(default)]
    pub target: BTreeMap<String, TargetDef>,
    #[serde(default, rename = "external")]
    pub externals: BTreeMap<String, ExternalDep>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Project {
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub default_target: Option<String>,
}

fn default_version() -> String {
    "0.1.0".to_owned()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Toolchain {
    pub c: Option<String>,
    pub cxx: Option<String>,
    pub ar: Option<String>,
    pub linker: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CStandard {
    C99,
    C11,
    C17,
    C23,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename = "lowercase")]
pub enum CxxStandard {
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
            CxxStandard::Cxx11 => "-std=c++11",
            CxxStandard::Cxx14 => "-std=c++14",
            CxxStandard::Cxx17 => "-std=c++17",
            CxxStandard::Cxx20 => "-std=c++20",
            CxxStandard::Cxx23 => "-std=c++23",
            CxxStandard::Cxx26 => "-std=c++26",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WarningLevel {
    None,
    #[default]
    Basic,
    Extra,
    Strict,
}

#[derive(Debug, Clone, Deserialize)]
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
}

#[derive(Debug, Clone, Deserialize)]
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
    pub packages: Vec<String>,
    #[serde(default)]
    pub externals: Vec<String>,
    #[serde(default)]
    pub warnings: WarningLevel,
    #[serde(default)]
    pub test: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct CustomTarget {
    pub command: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    #[serde(default)]
    pub deps: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum ExternalDep {
    PkgConfig {
        /// pkg-config package name; defaults to the dependency key
        package: Option<String>,
    },
    Vendored {
        path: String,
    },
    #[serde(rename_all = "kebab-case")]
    Prebuilt {
        #[serde(default)]
        include_dirs: Vec<String>,
        #[serde(default)]
        lib_dirs: Vec<String>,
        #[serde(default)]
        libs: Vec<String>,
    },
    Disabled,
}
