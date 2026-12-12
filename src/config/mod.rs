//! Manifest loading and validation: TOML → typed model → checked,
//! profile-merged `Resolved` ready for graph planning.
#![allow(dead_code)]

mod model;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use thiserror::Error;

#[allow(unused_imports)]
pub use model::{
    Cache, CStandard, CompileTarget, Config, CustomTarget, CxxStandard, Profile, SourceOverride,
    TargetDef, Toolchain, WarningLevel,
};

pub const MANIFEST_NAME: &str = "cbuild.toml";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unknown target `{0}` in `deps` of target `{1}`")]
    UnknownDep(String, String),
    #[error(
        "target `{0}` cannot depend on `{1}` (only static, shared, and interface targets can be dependencies)"
    )]
    InvalidDepKind(String, String),
    #[error("dependency cycle detected: {}", .0.join(" -> "))]
    Cycle(Vec<String>),
    #[error("target `{0}` has no `sources`")]
    EmptySources(String),
    #[error("custom target `{0}` has an empty `command`")]
    EmptyCommand(String),
    #[error("custom target `{0}` has no `outputs`")]
    EmptyOutputs(String),
    #[error("`default_target` is `{0}` but no such target exists")]
    UnknownDefaultTarget(String),
    #[error("target `{0}`: profile override `{1}` references an unknown profile")]
    UnknownProfileOverride(String, String),
    #[error("target `{0}`: `abi-version` is only valid on `shared` targets")]
    InvalidAbiVersion(String),
    #[error("no targets are defined")]
    NoTargets,
}

/// A parsed and validated configuration, with built-in profiles merged in.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub config: Config,
    pub profiles: BTreeMap<String, Profile>,
}

impl Resolved {
    pub fn default_target(&self) -> Result<&str> {
        match &self.config.project.default_target {
            Some(name) => Ok(name),
            None if self.config.target.len() == 1 => Ok(self.config.target.keys().next().unwrap()),
            None => Err(ConfigError::NoTargets.into()),
        }
    }
}

/// Load, parse, and validate `cbuild.toml` under `root`.
pub fn load(root: &Path) -> Result<Resolved> {
    let manifest = root.join(MANIFEST_NAME);
    let text = std::fs::read_to_string(&manifest)
        .with_context(|| format!("failed to read {}", manifest.display()))?;
    parse(&text).with_context(|| format!("failed to parse {}", manifest.display()))
}

/// Parse manifest text and run all validation. Exposed for tests.
pub fn parse(text: &str) -> Result<Resolved> {
    let config: Config = toml::from_str(text)?;
    let profiles = builtin_profiles(&config);
    let resolved = Resolved { config, profiles };
    validate(&resolved)?;
    Ok(resolved)
}

/// Built-in `debug` and `release` profiles, overridden by user entries.
fn builtin_profiles(config: &Config) -> BTreeMap<String, Profile> {
    let mut profiles = BTreeMap::new();
    profiles.insert("debug".to_owned(), Profile::default());
    profiles.insert(
        "release".to_owned(),
        Profile {
            defines: vec!["NDEBUG".to_owned()],
            ..Profile::default()
        },
    );
    for (name, profile) in &config.profile {
        let builtin = profiles.get_mut(name);
        match builtin {
            Some(builtin) => {
                if profile.c_standard.is_some() {
                    builtin.c_standard = profile.c_standard;
                }
                if profile.cxx_standard.is_some() {
                    builtin.cxx_standard = profile.cxx_standard;
                }
                builtin.flags.extend(profile.flags.iter().cloned());
                builtin
                    .link_flags
                    .extend(profile.link_flags.iter().cloned());
                builtin.defines.extend(profile.defines.iter().cloned());
            }
            None => {
                profiles.insert(name.clone(), profile.clone());
            }
        }
    }
    profiles
}

fn validate(resolved: &Resolved) -> Result<()> {
    let config = &resolved.config;
    if config.target.is_empty() {
        return Err(ConfigError::NoTargets.into());
    }

    for (name, def) in &config.target {
        match def {
            TargetDef::Executable(t) | TargetDef::Static(t) | TargetDef::Shared(t) => {
                if t.sources.is_empty() {
                    return Err(ConfigError::EmptySources(name.clone()).into());
                }
                if t.abi_version.is_some() && !matches!(def, TargetDef::Shared(_)) {
                    return Err(ConfigError::InvalidAbiVersion(name.clone()).into());
                }
            }
            TargetDef::Interface(_) => {}
            TargetDef::Custom(c) => {
                if c.command.is_empty() {
                    return Err(ConfigError::EmptyCommand(name.clone()).into());
                }
                if c.outputs.is_empty() {
                    return Err(ConfigError::EmptyOutputs(name.clone()).into());
                }
            }
        }

        for dep in def.deps() {
            let Some(dep_def) = config.target.get(dep) else {
                return Err(ConfigError::UnknownDep(dep.clone(), name.clone()).into());
            };
            if matches!(dep_def, TargetDef::Executable(_)) {
                return Err(ConfigError::InvalidDepKind(name.clone(), dep.clone()).into());
            }
        }
    }

    for (name, def) in &config.target {
        let Some(compile) = def.compile() else { continue };
        for po_name in compile.profile.keys() {
            if po_name != "debug"
                && po_name != "release"
                && !config.profile.contains_key(po_name)
            {
                return Err(ConfigError::UnknownProfileOverride(
                    name.clone(),
                    po_name.clone(),
                )
                .into());
            }
        }
    }

    if let Some(default_target) = &config.project.default_target
        && !config.target.contains_key(default_target) {
            return Err(ConfigError::UnknownDefaultTarget(default_target.clone()).into());
        }

    detect_cycles(&config.target)?;

    Ok(())
}

fn detect_cycles(targets: &BTreeMap<String, TargetDef>) -> Result<()> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Unvisited,
        InProgress,
        Done,
    }

    let mut mark: BTreeMap<&str, Mark> = targets
        .keys()
        .map(|k| (k.as_str(), Mark::Unvisited))
        .collect();
    let mut stack: Vec<&str> = Vec::new();

    for name in targets.keys() {
        visit(name, targets, &mut mark, &mut stack)?;
    }

    fn visit<'a>(
        name: &'a str,
        targets: &'a BTreeMap<String, TargetDef>,
        mark: &mut BTreeMap<&'a str, Mark>,
        stack: &mut Vec<&'a str>,
    ) -> Result<()> {
        match mark[name] {
            Mark::Done => return Ok(()),
            Mark::InProgress => {
                let cycle = stack.clone();
                return Err(
                    ConfigError::Cycle(cycle.into_iter().map(str::to_owned).collect()).into(),
                );
            }
            Mark::Unvisited => {}
        }
        mark.insert(name, Mark::InProgress);
        stack.push(name);
        for dep in targets[name].deps() {
            visit(dep, targets, mark, stack)?;
        }
        stack.pop();
        mark.insert(name, Mark::Done);
        Ok(())
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
        [project]
        name = "demo"

        [target.app]
        type = "executable"
        sources = ["src/**.cpp"]
    "#;

    #[test]
    fn minimal_config_parses() {
        let resolved = parse(MINIMAL).unwrap();
        assert_eq!(resolved.config.project.name, "demo");
        assert_eq!(resolved.default_target().unwrap(), "app");
        // built-in profiles exist
        assert!(resolved.profiles.contains_key("debug"));
        assert!(resolved.profiles.contains_key("release"));
        // release gets NDEBUG by default
        assert_eq!(resolved.profiles["release"].defines, ["NDEBUG"]);
    }

    #[test]
    fn user_profiles_overlay_builtins() {
        let text = r#"
            [project]
            name = "demo"

            [profile.release]
            cxx-standard = "c++20"
            flags = ["-O3"]

            [target.app]
            type = "executable"
            sources = ["src/**.cpp"]
        "#;
        let resolved = parse(text).unwrap();
        let release = &resolved.profiles["release"];
        assert_eq!(release.cxx_standard, Some(CxxStandard::Cxx20));
        // user flags are appended, builtin NDEBUG kept
        assert!(release.flags.contains(&"-O3".to_owned()));
        assert!(release.defines.contains(&"NDEBUG".to_owned()));
        // debug stays builtin default
        assert_eq!(resolved.profiles["debug"].flags.len(), 0);
    }

    #[test]
    fn unknown_dep_is_rejected() {
        let text = r#"
            [project]
            name = "demo"

            [target.app]
            type = "executable"
            sources = ["src/**.cpp"]
            deps = ["missing"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("unknown target `missing`"), "got: {err}");
        assert!(err.contains("`app`"), "got: {err}");
    }

    #[test]
    fn dependency_cycle_is_rejected() {
        let text = r#"
            [project]
            name = "demo"

            [target.a]
            type = "static"
            sources = ["a.cpp"]
            deps = ["b"]

            [target.b]
            type = "static"
            sources = ["b.cpp"]
            deps = ["a"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("cycle"), "got: {err}");
    }

    #[test]
    fn dep_on_executable_is_rejected() {
        let text = r#"
            [project]
            name = "demo"

            [target.lib]
            type = "static"
            sources = ["lib.cpp"]
            deps = ["tool"]

            [target.tool]
            type = "executable"
            sources = ["tool.cpp"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("cannot depend on `tool`"), "got: {err}");
    }

    #[test]
    fn custom_target_requires_command_and_outputs() {
        let text = r#"
            [project]
            name = "demo"

            [target.gen]
            type = "custom"
            command = ["protoc"]
            inputs = ["msg.proto"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("`outputs`"), "got: {err}");

        let text = r#"
            [project]
            name = "demo"

            [target.gen]
            type = "custom"
            command = ["protoc"]
            outputs = []
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("no `outputs`"), "got: {err}");

        let text = text.replace("command = [\"protoc\"]", "command = []");
        let err = parse(&text).unwrap_err().to_string();
        assert!(err.contains("empty `command`"), "got: {err}");
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let text = r#"
            [project]
            name = "demo"
            typo = true

            [target.app]
            type = "executable"
            sources = ["src/**.cpp"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("unknown field"), "got: {err}");
    }

    #[test]
    fn unknown_target_type_is_rejected() {
        let text = r#"
            [project]
            name = "demo"

            [target.app]
            type = "library"
            sources = ["src/**.cpp"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("unknown variant"), "got: {err}");
    }

    #[test]
    fn default_target_validation() {
        let text = r#"
            [project]
            name = "demo"
            default-target = "nope"

            [target.app]
            type = "executable"
            sources = ["src/**.cpp"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("no such target"), "got: {err}");
    }

    #[test]
    fn empty_sources_rejected_for_compile_targets() {
        let text = r#"
            [project]
            name = "demo"

            [target.lib]
            type = "static"
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("no `sources`"), "got: {err}");
    }

    #[test]
    fn interface_target_may_have_no_sources() {
        let text = r#"
            [project]
            name = "demo"

            [target.headers]
            type = "interface"
            includes = ["include"]

            [target.app]
            type = "executable"
            sources = ["src/**.cpp"]
            deps = ["headers"]
        "#;
        parse(text).unwrap();
    }

    #[test]
    fn toml_syntax_error_reports_location() {
        let text = r#"
            [project
            name = "demo"
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("line 2"), "got: {err}");
    }

    #[test]
    fn target_level_schema_extras_parse() {
        let text = r#"
            [project]
            name = "demo"

            [target.lib]
            type = "static"
            sources = ["lib/**.cpp"]
            cxx-standard = "c++20"
            link-flags = ["-Wl,--version-script=lib.map"]
            link-dirs = ["third_party/out"]

            [target.lib.profile.release]
            flags = ["-O3"]
            defines = ["REL=1"]

            [[target.lib.overrides]]
            sources = ["third_party/foo/**.cpp", "!third_party/foo/skip/**"]
            flags = ["-O0"]
            defines = ["VENDORED=1"]
            warnings = "none"
        "#;
        let resolved = parse(text).unwrap();
        let lib = resolved.config.target["lib"].compile().unwrap();
        assert_eq!(lib.cxx_standard, Some(CxxStandard::Cxx20));
        assert_eq!(lib.link_flags, ["-Wl,--version-script=lib.map"]);
        assert_eq!(lib.link_dirs, ["third_party/out"]);
        assert_eq!(lib.profile["release"].flags, ["-O3"]);
        assert_eq!(lib.overrides.len(), 1);
        assert_eq!(lib.overrides[0].warnings, Some(WarningLevel::None));
    }

    #[test]
    fn profile_override_unknown_profile_is_rejected() {
        let text = r#"
            [project]
            name = "demo"

            [target.lib]
            type = "static"
            sources = ["lib.cpp"]

            [target.lib.profile.nightly]
            flags = ["-O3"]
        "#;
        let err = parse(text).unwrap_err().to_string();
        assert!(err.contains("unknown profile"), "got: {err}");
    }
}
