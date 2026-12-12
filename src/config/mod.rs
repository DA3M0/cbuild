//! Manifest loading and validation: TOML → typed model → checked,
//! profile-merged `Resolved` ready for graph planning.
#![allow(dead_code)]

mod model;
mod templates;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use thiserror::Error;

#[allow(unused_imports)]
pub use model::{
    Cache, CStandard, CompileTarget, Config, CustomTarget, CxxStandard, Profile, Project,
    SourceOverride, TargetDef, Toolchain, WarningLevel, Workspace,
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
    #[error("no `default-target` set; available targets: {available}")]
    NoDefaultTarget { available: String },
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
            None => {
                let available = self.config.target.keys().cloned().collect::<Vec<_>>().join(", ");
                Err(ConfigError::NoDefaultTarget { available }.into())
            }
        }
    }
}

/// Load, parse, and validate `cbuild.toml` under `root` (no features enabled).
pub fn load(root: &Path) -> Result<Resolved> {
    load_with_features(root, &[])
}

/// Load with the given feature set enabled (conditional targets whose
/// `features` are all listed participate in the build).
pub fn load_with_features(root: &Path, features: &[String]) -> Result<Resolved> {
    let manifest = root.join(MANIFEST_NAME);
    let text = std::fs::read_to_string(&manifest)
        .with_context(|| format!("failed to read {}", manifest.display()))?;
    parse_with_features_inner(root, &text, features, false)
        .with_context(|| format!("failed to parse {}", manifest.display()))
}

/// Parse manifest text and run all validation. Exposed for tests.
pub fn parse(text: &str) -> Result<Resolved> {
    parse_with_features_inner(Path::new("."), text, &[], false)
}

/// `is_member` disables validation: workspace members are validated after
/// being merged into the unified graph (cross-package deps cannot resolve
/// within a single member).
fn parse_with_features_inner(
    root: &Path,
    text: &str,
    features: &[String],
    is_member: bool,
) -> Result<Resolved> {
    let mut value: toml::Value = toml::from_str(text)?;
    templates::resolve_templates(&mut value)?;

    let mut config: Config = value.try_into()?;

    // Conditional targets: dropped unless every listed platform matches the
    // current OS and every listed feature is enabled.
    let current = current_platform();
    config.target.retain(|name, def| {
        let (platforms, features_req) = (def.platforms(), def.features());
        let platform_ok = platforms.iter().all(|p| platform_matches(p, &current));
        let feature_ok = features_req.iter().all(|f| features.contains(f));
        let keep = platform_ok && feature_ok;
        if !keep {
            eprintln!(
                "note: target `{name}` excluded (platforms={platforms:?}, features={features_req:?}; enabled: {features:?})"
            );
        }
        keep
    });

    // A pure workspace root (no [project]) has an empty name; that is fine
    // as long as it has no targets of its own.
    let is_pure_workspace = config.workspace.is_some() && config.target.is_empty();
    let _ = is_pure_workspace;

    // Workspace: merge member packages into one graph. Member targets are
    // namespaced `package/target`; member-relative paths are normalized to
    // workspace-root-relative so the graph planner stays unchanged.
    if let Some(workspace) = config.workspace.clone() {
        let mut merged_targets = config.target.clone();
        let root_pkg = config.project.name.clone();
        // Root package targets keep their plain names when the root has no
        // [project].name collision; prefix them like members for uniformity.
        if !merged_targets.is_empty() {
            let renamed = merged_targets
                .into_iter()
                .map(|(k, v)| (format!("{root_pkg}/{k}"), v))
                .collect();
            merged_targets = renamed;
        }
        for member_raw in &workspace.members {
            let member = member_raw.trim_start_matches("./");
            let member_dir = root.join(member);
            let member_manifest = member_dir.join(MANIFEST_NAME);
            if !member_manifest.exists() {
                return Err(anyhow::anyhow!(
                    "workspace member `{member}` has no {}",
                    MANIFEST_NAME
                ));
            }
            let member_text = std::fs::read_to_string(&member_manifest)
                .with_context(|| format!("failed to read {}", member_manifest.display()))?;
            let member_resolved = parse_with_features_inner(&member_dir, &member_text, features, true)
                .with_context(|| format!("workspace member `{member}`"))?;
            let pkg = member_resolved.config.project.name.clone();
            if pkg.is_empty() {
                return Err(anyhow::anyhow!(
                    "workspace member `{member}` has no project name"
                ));
            }
            for (target_name, mut def) in member_resolved.config.target {
                let qualified = format!("{pkg}/{target_name}");
                normalize_member_paths(&mut def, member);
                if merged_targets.contains_key(&qualified) {
                    return Err(anyhow::anyhow!(
                        "duplicate target `{qualified}` in workspace"
                    ));
                }
                // Rewrite same-package dep references to qualified names.
                for dep in def.deps_mut() {
                    if !dep.contains('/') {
                        *dep = format!("{pkg}/{dep}");
                    }
                }
                merged_targets.insert(qualified, def);
            }
        }
        config.target = merged_targets;
    }

    let profiles = builtin_profiles(&config);
    let resolved = Resolved { config, profiles };
    if !is_member {
        validate(&resolved)?;
    }
    Ok(resolved)
}

/// Normalize member-relative paths in a target definition to
/// workspace-root-relative.
fn normalize_member_paths(def: &mut TargetDef, member_dir: &str) {
    fn prefix(list: &mut [String], member_dir: &str) {
        for p in list.iter_mut() {
            let joined = Path::new(member_dir).join(&*p);
            *p = joined.to_string_lossy().to_string();
        }
    }
    match def {
        TargetDef::Executable(t) | TargetDef::Static(t) | TargetDef::Shared(t) => {
            prefix(&mut t.sources, member_dir);
            prefix(&mut t.includes, member_dir);
            prefix(&mut t.private_includes, member_dir);
            prefix(&mut t.private_defines, member_dir);
            prefix(&mut t.link_dirs, member_dir);
            prefix(&mut t.install_headers, member_dir);
            for ov in &mut t.overrides {
                prefix(&mut ov.sources, member_dir);
            }
        }
        TargetDef::Interface(t) => {
            prefix(&mut t.sources, member_dir);
            prefix(&mut t.includes, member_dir);
        }
        TargetDef::Custom(t) => {
            prefix(&mut t.inputs, member_dir);
            prefix(&mut t.outputs, member_dir);
            if let Some(wd) = t.work_dir.as_mut() {
                *wd = Path::new(member_dir).join(&*wd).to_string_lossy().to_string();
            }
        }
    }
}

/// Extract `platforms` / `features` arrays for a target from the raw TOML
/// (they are consumed during load and are not part of the typed schema).
fn conditional_attrs(value: &toml::Value, name: &str) -> (Vec<String>, Vec<String>) {
    let get_list = |key: &str| -> Vec<String> {
        value
            .get("target")
            .and_then(|t| t.get(name))
            .and_then(|t| t.get(key))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    (get_list("platforms"), get_list("features"))
}

/// The platform token for the running OS. Linux-only today; "unix" also
/// matches.
fn current_platform() -> String {
    "linux".to_owned()
}

fn platform_matches(token: &str, current: &str) -> bool {
    token == "all" || token == current || (token == "unix" && current == "linux")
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
    if config.target.is_empty() && config.workspace.is_none() {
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
