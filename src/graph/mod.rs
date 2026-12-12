//! Build-graph planning: expands the target closure into a topologically
//! ordered DAG of compile/archive/link/generation nodes with all flags
//! fully resolved. This is where target semantics live.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use globset::GlobBuilder;

pub mod fingerprint;

use crate::config::{self, Config, Profile, Resolved, TargetDef};
use crate::toolchain::{CompileInputs, Toolchain};

/// A fully expanded, topologically ordered build plan.
pub struct Plan {
    pub target: String,
    /// Final artifact of the requested target (consumed by `cbuild run`).
    #[allow(dead_code)]
    pub output: PathBuf,
    /// Nodes in dependency-first order; `deps` indexes into this Vec.
    pub nodes: Vec<Node>,
    /// Directories that must exist before any node runs.
    pub dirs: Vec<PathBuf>,
}

pub struct Node {
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub deps: Vec<usize>,
    /// Artifact this node produces, if any (object, archive, shared lib, binary).
    pub output: Option<PathBuf>,
    /// Stable identity: hash of program + full argument list.
    pub key: String,
    /// Compile input source, for compile nodes.
    pub source: Option<PathBuf>,
    /// Where the compiler writes discovered header dependencies.
    pub dep_file: Option<PathBuf>,
    /// Declared input files (custom command nodes).
    pub input_files: Vec<PathBuf>,
    /// Declared output files (custom command nodes), checked for existence.
    pub output_files: Vec<PathBuf>,
    /// Working directory override (custom nodes with `work-dir`).
    pub cwd: Option<PathBuf>,
}

/// Expand the target closure into a fully resolved, dependency-first plan.
pub fn plan(
    resolved: &Resolved,
    root: &Path,
    profile_name: &str,
    profile: &Profile,
    tc: &Toolchain,
    target_name: &str,
) -> Result<Plan> {
    let config = &resolved.config;

    let mut order = Vec::new();
    let mut visited = BTreeSet::new();
    postorder(target_name, config, &mut order, &mut visited)?;

    // Includes/defines inherited from dependencies (public propagation);
    // custom targets contribute their declared includes/defines like
    // compile targets do.
    let mut inherited: BTreeMap<&str, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for name in &order {
        let def = &config.target[name];
        let mut includes = Vec::new();
        let mut defines = Vec::new();
        if let Some(compile) = def.compile() {
            includes.extend(compile.includes.iter().cloned());
            defines.extend(compile.defines.iter().cloned());
        }
        if let Some(custom) = def.custom() {
            includes.extend(custom.includes.iter().cloned());
            defines.extend(custom.defines.iter().cloned());
        }
        for dep in def.deps() {
            let (dep_includes, dep_defines) = &inherited[dep.as_str()];
            includes.extend(dep_includes.iter().cloned());
            defines.extend(dep_defines.iter().cloned());
        }
        inherited.insert(name.as_str(), (dedup(includes), dedup(defines)));
    }

    // `-l` flags from the whole closure, plus whether a shared lib is involved.
    let mut links = Vec::new();
    for name in &order {
        if let Some(compile) = config.target[name].compile() {
            links.extend(compile.links.iter().map(|lib| format!("-l{lib}")));
        }
    }
    let links = dedup(links);
    let has_shared = order
        .iter()
        .any(|name| matches!(config.target[name], TargetDef::Shared(_)));

    let build_dir = root.join("build").join(profile_name);
    let mut nodes: Vec<Node> = Vec::new();
    let mut final_node: BTreeMap<&str, usize> = BTreeMap::new();
    let mut dirs = vec![build_dir.clone()];

    // Final nodes of custom targets and their declared outputs, for
    // dependents to consume.
    let mut custom_nodes: BTreeMap<&str, usize> = BTreeMap::new();
    let mut custom_outputs: BTreeMap<&str, Vec<PathBuf>> = BTreeMap::new();

    for name in &order {
        let def = &config.target[name];

        if let TargetDef::Custom(c) = def {
            let program = crate::util::find_in_path(&c.command[0]).with_context(|| {
                format!("target `{name}`: program `{}` not found", c.command[0])
            })?;
            let args: Vec<String> = c.command[1..].to_vec();
            let deps: Vec<usize> = def
                .deps()
                .iter()
                .filter_map(|dep| final_node.get(dep.as_str()).copied())
                .collect();
            let label = format!(
                "GEN {}",
                c.outputs.first().map(String::as_str).unwrap_or(name)
            );
            nodes.push(Node {
                label,
                key: fingerprint::key_for(&program, &args, ""),
                program,
                args,
                deps,
                output: None,
                source: None,
                dep_file: None,
                input_files: c.inputs.iter().map(PathBuf::from).collect(),
                output_files: c.outputs.iter().map(PathBuf::from).collect(),
                cwd: c.work_dir.as_ref().map(|d| root.join(d)),
            });
            custom_nodes.insert(name.as_str(), nodes.len() - 1);
            final_node.insert(name.as_str(), nodes.len() - 1);
            custom_outputs.insert(name.as_str(), c.outputs.iter().map(PathBuf::from).collect());
            continue;
        }

        let compile_t = def.compile();
        let (sources, warnings, own_includes, own_defines, own_private) = match def {
            TargetDef::Executable(t) | TargetDef::Static(t) | TargetDef::Shared(t) => {
                let sources = expand_sources(root, &t.sources)
                    .with_context(|| format!("target `{name}`: failed to expand sources"))?;
                let includes: Vec<String> = t.includes.iter()
                    .chain(t.private_includes.iter())
                    .cloned()
                    .collect();
                let defines: Vec<String> = t.defines.iter()
                    .chain(t.private_defines.iter())
                    .cloned()
                    .collect();
                (Some(sources), t.warnings, includes, defines, t.private_links.clone())
            }
            TargetDef::Interface(_) => {
                (None, config::WarningLevel::Basic, Vec::new(), Vec::new(), Vec::new())
            }
            TargetDef::Custom(_) => unreachable!("handled above"),
        };

        let mut compile_nodes = Vec::new();
        if let Some(sources) = sources {
            // Outputs of directly-depended custom targets: source files
            // become extra compile units, and nothing here may re-glob them.
            let generated: Vec<PathBuf> = def
                .deps()
                .iter()
                .filter_map(|dep| custom_outputs.get(dep.as_str()))
                .flatten()
                .filter(|o| {
                    matches!(
                        o.extension().and_then(|e| e.to_str()),
                        Some("c") | Some("cpp") | Some("cc") | Some("cxx")
                    )
                })
                .cloned()
                .collect();
            let mut gen_units = generated.clone();
            gen_units.sort();
            let mut sources = sources;
            sources.retain(|s| !generated.contains(s));

            let combined: Vec<PathBuf> = sources
                .into_iter()
                .chain(gen_units.iter().cloned())
                .collect();
            if combined.is_empty() {
                bail!("target `{name}` matched no source files");
            }
            let is_shared = matches!(def, TargetDef::Shared(_));
            let obj_dir = build_dir.join("obj").join(name);
            dirs.push(obj_dir.clone());
            // Compile units must run after generation nodes of direct deps.
            let gen_deps: Vec<usize> = def
                .deps()
                .iter()
                .filter_map(|dep| custom_nodes.get(dep.as_str()).copied())
                .collect();

            let compile_t = compile_t.with_context(|| {
                format!("target `{name}`: custom targets cannot compile sources")
            })?;
            let mut flags = profile.flags.clone();
            flags.extend(compile_t.flags.iter().cloned());
            let mut link_flags = profile.link_flags.clone();
            link_flags.extend(compile_t.link_flags.iter().cloned());
            // Per-profile target override, applied only for the active profile.
            if let Some(po) = compile_t.profile.get(profile_name) {
                flags.extend(po.flags.iter().cloned());
                link_flags.extend(po.link_flags.iter().cloned());
            }
            if is_shared {
                flags.push("-fPIC".to_owned());
            }
            // Per-source override matchers, built once per target.
            let override_matchers: Vec<(globset::GlobMatcher, &crate::config::SourceOverride)> =
                compile_t.overrides.iter().filter_map(|ov| {
                    let include_globs: Vec<globset::GlobMatcher> = ov.sources.iter()
                        .filter_map(|p| {
                            GlobBuilder::new(&rewrite_recursive(p))
                                .literal_separator(true)
                                .build()
                                .ok()
                                .map(|g| g.compile_matcher())
                        })
                        .collect();
                    if include_globs.is_empty() {
                        None
                    } else {
                        Some((include_globs, ov))
                    }
                })
                .flat_map(|(ms, ov)| {
                    // each pattern gets its own matcher entry paired with ov
                    ms.into_iter().map(move |m| (m, ov)).collect::<Vec<_>>()
                })
                .collect();
            let (dep_includes, dep_defines) = &inherited[name.as_str()];

            for source in &combined {
                // Keep the full source filename (e.g. `foo.c.o` vs `foo.cpp.o`)
                // so same-basename C/C++ sources never collide on one object.
                let obj = obj_dir.join(format!("{}.o", source.display()));
                let dep_out = obj_dir.join(format!("{}.d", source.display()));
                let is_c = source.extension().is_some_and(|ext| ext == "c");

                // Resolution order (later wins): profile → target →
                // target's profile-override → per-source override.
                let mut unit_flags = flags.clone();
                let mut unit_warnings = warnings;
                // Resolution order (later wins): profile → target →
                // target's profile-override → per-source override.
                let matched_ov = override_matchers.iter().find(|(m, _)| m.is_match(source));
                let std_flag = if is_c {
                    compile_t.c_standard
                        .or(profile.c_standard)
                        .or_else(|| compile_t.profile.get(profile_name).and_then(|p| p.c_standard))
                        .or_else(|| matched_ov.and_then(|(_, ov)| ov.c_standard))
                        .map(|s| s.flag())
                } else {
                    compile_t.cxx_standard
                        .or(profile.cxx_standard)
                        .or_else(|| compile_t.profile.get(profile_name).and_then(|p| p.cxx_standard))
                        .or_else(|| matched_ov.and_then(|(_, ov)| ov.cxx_standard))
                        .map(|s| s.flag())
                };
                if let Some((_, ov)) = matched_ov {
                    unit_flags.extend(ov.flags.iter().cloned());
                    if let Some(w) = ov.warnings {
                        unit_warnings = w;
                    }
                }
                let program = if is_c { tc.cc.clone() } else { tc.cxx.clone() };

                let mut unit_includes = own_includes.clone();
                unit_includes.extend(dep_includes.iter().cloned());
                let mut unit_defines = own_defines.clone();
                unit_defines.extend(dep_defines.iter().cloned());
                unit_defines.extend(profile.defines.iter().cloned());
                if let Some((_, ov)) = override_matchers.iter().find(|(m, _)| {
                    m.is_match(source)
                }) {
                    unit_defines.extend(ov.defines.iter().cloned());
                }

                let args = Toolchain::compile_args(
                    &CompileInputs {
                        std_flag,
                        profile_flags: &unit_flags,
                        warning_level: unit_warnings,
                        includes: &dedup(unit_includes),
                        defines: &dedup(unit_defines),
                    },
                    source,
                    &obj,
                    &dep_out,
                );
                nodes.push(Node {
                    label: format!("{} {}", if is_c { "CC" } else { "CXX" }, source.display()),
                    key: fingerprint::key_for(&program, &args, &tc.version),
                    program,
                    args,
                    deps: gen_deps.clone(),
                    output: Some(obj),
                    source: Some(source.clone()),
                    dep_file: Some(dep_out),
                    input_files: Vec::new(),
                    output_files: Vec::new(),
                    cwd: None,
                });
                compile_nodes.push(nodes.len() - 1);
            }
        }

        let dep_final: Vec<usize> = def
            .deps()
            .iter()
            .filter_map(|dep| final_node.get(dep.as_str()).copied())
            .collect();

        match def {
            TargetDef::Executable(_) => {
                let output = build_dir.join(name);
                let mut args: Vec<String> = compile_nodes
                    .iter()
                    .map(|&i| node_output(&nodes[i]))
                    .collect();
                args.extend(profile.link_flags.iter().cloned());
                if let Some(compile_t) = compile_t {
                    args.extend(compile_t.link_flags.iter().cloned());
                    if let Some(po) = compile_t.profile.get(profile_name) {
                        args.extend(po.link_flags.iter().cloned());
                    }
                    for dir in &compile_t.link_dirs {
                        args.push(format!("-L{dir}"));
                    }
                }
                args.extend(closure_link_inputs(&order, name, config, &build_dir));
                args.extend(private_link_flags(&order, name, config, &own_private));
                args.extend(links.iter().cloned());
                if has_shared {
                    args.push("-Wl,-rpath,$ORIGIN".to_owned());
                }
                args.push("-o".to_owned());
                args.push(output.display().to_string());
                let mut deps = compile_nodes;
                deps.extend(dep_final);
                nodes.push(Node {
                    label: format!("LINK {}", output.display()),
                    key: fingerprint::key_for(&tc.cxx, &args, &tc.version),
                    program: tc.cxx.clone(),
                    args,
                    deps,
                    output: Some(output),
                    source: None,
                    dep_file: None,
                    input_files: Vec::new(),
                    output_files: Vec::new(),
                    cwd: None,
                });
                final_node.insert(name.as_str(), nodes.len() - 1);
            }
            TargetDef::Static(_) => {
                let output = build_dir.join(format!("lib{name}.a"));
                let mut args = vec!["rcs".to_owned(), output.display().to_string()];
                args.extend(compile_nodes.iter().map(|&i| node_output(&nodes[i])));
                nodes.push(Node {
                    label: format!("AR {}", output.display()),
                    key: fingerprint::key_for(&tc.ar, &args, &tc.version),
                    program: tc.ar.clone(),
                    args,
                    deps: compile_nodes,
                    output: Some(output),
                    source: None,
                    dep_file: None,
                    input_files: Vec::new(),
                    output_files: Vec::new(),
                    cwd: None,
                });
                final_node.insert(name.as_str(), nodes.len() - 1);
            }
            TargetDef::Shared(t) => {
                let (filename, soname) = match &t.abi_version {
                    Some(abi) => (format!("lib{name}.so.{abi}"), format!("lib{name}.so.{abi}")),
                    None => (format!("lib{name}.so"), format!("lib{name}.so")),
                };
                let output = build_dir.join(&filename);
                let mut args: Vec<String> = compile_nodes
                    .iter()
                    .map(|&i| node_output(&nodes[i]))
                    .collect();
                args.push("-shared".to_owned());
                args.push(format!("-Wl,-soname,{soname}"));
                args.extend(profile.link_flags.iter().cloned());
                args.extend(t.link_flags.iter().cloned());
                if let Some(po) = t.profile.get(profile_name) {
                    args.extend(po.link_flags.iter().cloned());
                }
                for dir in &t.link_dirs {
                    args.push(format!("-L{dir}"));
                }
                args.extend(t.link_flags.iter().cloned());
                if let Some(po) = t.profile.get(profile_name) {
                    args.extend(po.link_flags.iter().cloned());
                }
                for dir in &t.link_dirs {
                    args.push(format!("-L{dir}"));
                }
                args.extend(closure_link_inputs(&order, name, config, &build_dir));
                args.extend(private_link_flags(&order, name, config, &own_private));
                args.extend(links.iter().cloned());
                if has_shared {
                    args.push("-Wl,-rpath,$ORIGIN".to_owned());
                }
                args.push("-o".to_owned());
                args.push(output.display().to_string());
                let mut deps = compile_nodes;
                deps.extend(dep_final);
                nodes.push(Node {
                    label: format!("SO {}", output.display()),
                    key: fingerprint::key_for(&tc.cxx, &args, &tc.version),
                    program: tc.cxx.clone(),
                    args,
                    deps,
                    output: Some(output),
                    source: None,
                    dep_file: None,
                    input_files: Vec::new(),
                    output_files: Vec::new(),
                    cwd: None,
                });
                let link_idx = nodes.len() - 1;

                if t.abi_version.is_some() {
                    // Dev symlink lib<name>.so -> versioned soname file.
                    let symlink = build_dir.join(format!("lib{name}.so"));
                    let ln = crate::util::find_in_path("ln")
                        .context("`ln` not found (required for abi-versioned shared libraries)")?;
                    let args = vec!["-sf".to_owned(), filename, symlink.display().to_string()];
                    nodes.push(Node {
                        label: format!("LN {}", symlink.display()),
                        key: fingerprint::key_for(&ln, &args, ""),
                        program: ln,
                        args,
                        deps: vec![link_idx],
                        output: Some(symlink),
                        source: None,
                        dep_file: None,
                        input_files: Vec::new(),
                        output_files: Vec::new(),
                        cwd: None,
                    });
                    final_node.insert(name.as_str(), nodes.len() - 1);
                } else {
                    final_node.insert(name.as_str(), link_idx);
                }
            }
            TargetDef::Interface(_) => {
                // Header-only: nothing to build; includes/defines already propagated.
            }
            TargetDef::Custom(_) => unreachable!("rejected above"),
        }
    }

    let output = match &config.target[target_name] {
        TargetDef::Executable(_) => build_dir.join(target_name),
        TargetDef::Static(_) => build_dir.join(format!("lib{target_name}.a")),
        TargetDef::Custom(c) => build_dir.join(
            c.outputs
                .first()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(target_name)),
        ),
        TargetDef::Shared(t) => match &t.abi_version {
            Some(abi) => build_dir.join(format!("lib{target_name}.so.{abi}")),
            None => build_dir.join(format!("lib{target_name}.so")),
        },
        _ => unreachable!(),
    };

    Ok(Plan {
        target: target_name.to_owned(),
        output,
        nodes,
        dirs,
    })
}

fn node_output(node: &Node) -> String {
    node.output
        .as_ref()
        .expect("compile nodes always have an output")
        .display()
        .to_string()
}


/// Private `-l` flags for a link step: the target's own private links plus
/// private links of static dependencies in the closure (static archives do
/// not link, so their private dependencies surface at the final link —
/// CMake's LINK_ONLY behavior).
fn private_link_flags(
    order: &[String],
    target: &str,
    config: &Config,
    own_private: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = own_private.iter().map(|l| format!("-l{l}")).collect();
    for name in order.iter().rev() {
        if name == target {
            continue;
        }
        if let TargetDef::Static(t) = &config.target[name] {
            out.extend(t.private_links.iter().map(|l| format!("-l{l}")));
        }
    }
    dedup(out)
}

/// Archive/shared inputs of every dependency target, dependents first
/// (postorder reversed), so symbol resolution order is correct.
fn closure_link_inputs(
    order: &[String],
    target: &str,
    config: &Config,
    build_dir: &Path,
) -> Vec<String> {
    let mut inputs = Vec::new();
    for name in order.iter().rev() {
        if name == target {
            continue;
        }
        match &config.target[name] {
            TargetDef::Static(_) => {
                inputs.push(build_dir.join(format!("lib{name}.a")).display().to_string())
            }
            TargetDef::Shared(_) => inputs.push(
                build_dir
                    .join(format!("lib{name}.so"))
                    .display()
                    .to_string(),
            ),
            _ => {}
        }
    }
    dedup(inputs)
}

fn postorder(
    name: &str,
    config: &Config,
    order: &mut Vec<String>,
    visited: &mut BTreeSet<String>,
) -> Result<()> {
    if !visited.insert(name.to_owned()) {
        return Ok(());
    }
    let def = config
        .target
        .get(name)
        .with_context(|| format!("unknown target `{name}`"))?;
    for dep in def.deps() {
        postorder(dep, config, order, visited)?;
    }
    order.push(name.to_owned());
    Ok(())
}

fn dedup(values: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    values
        .into_iter()
        .filter(|v| seen.insert(v.clone()))
        .collect()
}

/// Expand source patterns (relative to `root`) into a sorted, deduplicated
/// list of project-relative paths. Patterns prefixed with `!` are
/// exclusions applied after all includes have matched.
pub fn expand_sources(root: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_files(root, &mut files);

    let build_matcher = |pattern: &str| -> Result<_> {
        let rewritten = rewrite_recursive(pattern);
        Ok(GlobBuilder::new(&rewritten)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid glob pattern `{pattern}`"))?
            .compile_matcher())
    };

    let mut includes = Vec::new();
    let mut excludes = Vec::new();
    for pattern in patterns {
        if let Some(rest) = pattern.strip_prefix('!') {
            excludes.push(build_matcher(rest)?);
        } else {
            includes.push(build_matcher(pattern)?);
        }
    }
    if includes.is_empty() {
        bail!("no source include patterns (only exclusions given)");
    }

    let mut matched = BTreeSet::new();
    for file in files {
        let rel = file.strip_prefix(root).unwrap();
        if includes.iter().any(|m| m.is_match(rel))
            && !excludes.iter().any(|m| m.is_match(rel))
        {
            matched.insert(rel.to_owned());
        }
    }
    Ok(matched.into_iter().collect())
}

/// Treat `**.ext` as `**/*.ext` (recursive) — users write `src/**.cpp` to
/// mean "every .cpp under src", matching the init template.
fn rewrite_recursive(pattern: &str) -> String {
    if pattern.contains("**/") || !pattern.contains("**.") {
        pattern.to_owned()
    } else {
        pattern.replace("**.", "**/*.")
    }
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "build" || name == "target" {
            continue;
        }
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }


    fn fixture_load(root: &Path) -> (Resolved, Toolchain) {
        let resolved = config::load(root).unwrap();
        let tc = Toolchain::detect(&resolved.config.toolchain).unwrap();
        (resolved, tc)
    }

    #[allow(dead_code)]
    fn graph_plan(
        resolved: &Resolved,
        root: &Path,
        tc: &Toolchain,
        target: &str,
        profile_name: &str,
    ) -> Result<crate::graph::Plan> {
        let profile = resolved.profiles[profile_name].clone();
        plan(resolved, root, profile_name, &profile, tc, target)
    }

    #[test]
    fn target_std_overrides_profile() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "cbuild.toml", r#"
[project]
name = "demo"
default-target = "app"

[profile.debug]
cxx-standard = "c++17"

[target.app]
type = "executable"
cxx-standard = "c++20"
sources = ["src/**.cpp"]
"#);
        write(dir.path(), "src/main.cpp", "");

        let (resolved, tc) = fixture_load(dir.path());
        let plan = graph_plan(&resolved, dir.path(), &tc, "app", "debug").unwrap();
        let node = plan.nodes.iter().find(|n| n.source.is_some()).unwrap();
        assert!(
            node.args.contains(&"-std=c++20".to_owned()),
            "target std must override profile: {:?}",
            node.args
        );
    }

    #[test]
    fn per_source_override_applies_only_to_matched_units() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "cbuild.toml", r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]

    [[target.app.overrides]]
    sources = ["src/vendored/**.cpp"]
    flags = ["-O0"]
    defines = ["VENDORED=1"]
    warnings = "none"
"#);
        write(dir.path(), "src/main.cpp", "");
        write(dir.path(), "src/vendored/foo.cpp", "");

        let (resolved, tc) = fixture_load(dir.path());
        let plan = graph_plan(&resolved, dir.path(), &tc, "app", "debug").unwrap();

        let main = plan.nodes.iter().find(|n| n.label.contains("src/main.cpp")).unwrap();
        assert!(!main.args.contains(&"-O0".to_owned()), "{:?}", main.args);
        assert!(!main.args.contains(&"-DVENDORED=1".to_owned()));
        assert!(main.args.contains(&"-Wall".to_owned()));

        let vendored = plan.nodes.iter().find(|n| n.label.contains("vendored/foo.cpp")).unwrap();
        assert!(vendored.args.contains(&"-O0".to_owned()), "{:?}", vendored.args);
        assert!(vendored.args.contains(&"-DVENDORED=1".to_owned()));
        assert!(!vendored.args.contains(&"-Wall".to_owned()), "warnings=none must drop -Wall");
    }

    #[test]
    fn target_link_flags_dirs_and_profile_override_reach_link() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "cbuild.toml", r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
link-flags = ["-rdynamic"]
link-dirs = ["third_party/out"]

    [target.app.profile.release]
    link-flags = ["-flto"]
"#);
        write(dir.path(), "src/main.cpp", "");

        let (resolved, tc) = fixture_load(dir.path());
        let plan = graph_plan(&resolved, dir.path(), &tc, "app", "release").unwrap();
        let link = plan.nodes.last().unwrap();
        for flag in ["-rdynamic", "-flto", "-Lthird_party/out"] {
            assert!(link.args.contains(&flag.to_owned()), "missing {flag}: {:?}", link.args);
        }
    }

    const MANIFEST: &str = r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "static"
sources = ["lib/**.cpp"]
links = ["m"]
deps = ["base"]

[target.base]
type = "interface"
includes = ["include/base"]
defines = ["BASE=1"]
"#;

    fn fixture() -> (tempfile::TempDir, Resolved, Toolchain) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "cbuild.toml", MANIFEST);
        write(root, "src/main.cpp", "");
        write(root, "lib/core.cpp", "");

        let resolved = config::load(root).unwrap();
        let tc = Toolchain::detect(&resolved.config.toolchain).unwrap();
        (dir, resolved, tc)
    }

    #[test]
    fn plan_orders_dependencies_first() {
        let (dir, resolved, tc) = fixture();
        let profile = resolved.profiles["debug"].clone();
        let plan = plan(&resolved, dir.path(), "debug", &profile, &tc, "app").unwrap();

        let pos = |needle: &str| {
            plan.nodes
                .iter()
                .position(|n| n.label.contains(needle))
                .unwrap_or_else(|| panic!("no node containing `{needle}`"))
        };
        // core.cpp compiles before core is archived before app links
        assert!(pos("lib/core.cpp") < pos("AR"));
        assert!(pos("AR") < pos("LINK"));
    }

    #[test]
    fn transitive_links_reach_the_final_link() {
        let (dir, resolved, tc) = fixture();
        let profile = resolved.profiles["debug"].clone();
        let plan = plan(&resolved, dir.path(), "debug", &profile, &tc, "app").unwrap();
        let link = plan.nodes.last().unwrap();
        assert!(
            link.args.contains(&"-lm".to_owned()),
            "args: {:?}",
            link.args
        );
        assert!(
            link.args.iter().any(|a| a.ends_with("libcore.a")),
            "args: {:?}",
            link.args
        );
    }

    #[test]
    fn interface_includes_and_defines_propagate() {
        let (dir, resolved, tc) = fixture();
        let profile = resolved.profiles["debug"].clone();
        let plan = plan(&resolved, dir.path(), "debug", &profile, &tc, "app").unwrap();
        let app_compile = plan
            .nodes
            .iter()
            .find(|n| n.label.contains("src/main.cpp"))
            .unwrap();
        assert!(
            app_compile.args.contains(&"-Iinclude/base".to_owned()),
            "args: {:?}",
            app_compile.args
        );
        assert!(
            app_compile.args.contains(&"-DBASE=1".to_owned()),
            "args: {:?}",
            app_compile.args
        );
        // transitive: core's own compile units also get base's public defines
        let core_compile = plan
            .nodes
            .iter()
            .find(|n| n.label.contains("lib/core.cpp"))
            .unwrap();
        assert!(
            core_compile.args.contains(&"-DBASE=1".to_owned()),
            "args: {:?}",
            core_compile.args
        );
    }

    #[test]
    fn plan_dep_indices_are_topological() {
        let (dir, resolved, tc) = fixture();
        let profile = resolved.profiles["debug"].clone();
        let plan = plan(&resolved, dir.path(), "debug", &profile, &tc, "app").unwrap();
        for (i, node) in plan.nodes.iter().enumerate() {
            for &dep in &node.deps {
                assert!(dep < i, "node {i} depends on later node {dep}");
            }
        }
    }

    #[test]
    fn expand_sources_matches_recursive_glob() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.cpp", "int main(){}");
        write(dir.path(), "src/core/deep/nested.cpp", "");
        write(dir.path(), "include/only.h", "");
        write(dir.path(), "build/should/be/ignored.cpp", "");

        let sources = expand_sources(dir.path(), &["src/**.cpp".to_owned()]).unwrap();
        assert_eq!(
            sources,
            ["src/core/deep/nested.cpp", "src/main.cpp"]
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn expand_sources_supports_literal_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.cpp", "");
        write(dir.path(), "src/other.cpp", "");

        let sources = expand_sources(dir.path(), &["src/main.cpp".to_owned()]).unwrap();
        assert_eq!(sources, [PathBuf::from("src/main.cpp")]);
    }

    #[test]
    fn shared_soname_and_origin_rpath() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "shared"
abi-version = "2"
sources = ["lib/**.cpp"]
"#,
        );
        write(root, "src/main.cpp", "");
        write(root, "lib/core.cpp", "");

        let resolved = config::load(root).unwrap();
        let tc = Toolchain::detect(&resolved.config.toolchain).unwrap();
        let profile = resolved.profiles["debug"].clone();
        let plan = plan(&resolved, dir.path(), "debug", &profile, &tc, "app").unwrap();

        let so = plan.nodes.iter().find(|n| n.label.contains("SO ")).unwrap();
        assert!(
            so.args.contains(&"-Wl,-soname,libcore.so.2".to_owned()),
            "args: {:?}",
            so.args
        );
        assert!(
            so.args.iter().any(|a| a.ends_with("libcore.so.2")),
            "args: {:?}",
            so.args
        );

        let exe = plan.nodes.last().unwrap();
        assert!(
            exe.args.contains(&"-Wl,-rpath,$ORIGIN".to_owned()),
            "args: {:?}",
            exe.args
        );
        assert!(
            !exe.args.iter().any(|a| a.starts_with("-Wl,-rpath,/")),
            "rpath must be $ORIGIN, not absolute: {:?}",
            exe.args
        );
    }

    #[test]
    fn abi_version_rejected_on_static() {
        let text = r#"
[project]
name = "demo"

[target.lib]
type = "static"
abi-version = "1"
sources = ["lib.cpp"]
"#;
        let err = crate::config::parse(text).unwrap_err().to_string();
        assert!(
            err.contains("`abi-version` is only valid on `shared`"),
            "got: {err}"
        );
    }

    #[test]
    fn custom_target_feeds_generated_units_to_dependents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "cbuild.toml",
            r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["gen1"]

[target.gen1]
type = "custom"
command = ["true"]
inputs = ["tpl.txt"]
outputs = ["gen/out.cpp", "gen/out.h"]
includes = ["gen"]
"#,
        );
        write(root, "src/main.cpp", "");
        write(root, "tpl.txt", "");

        let resolved = config::load(root).unwrap();
        let tc = Toolchain::detect(&resolved.config.toolchain).unwrap();
        let profile = resolved.profiles["debug"].clone();
        let plan = plan(&resolved, dir.path(), "debug", &profile, &tc, "app").unwrap();

        let pos = |needle: &str| {
            plan.nodes
                .iter()
                .position(|n| n.label.contains(needle))
                .unwrap_or_else(|| panic!("no node containing `{needle}`"))
        };
        let gen_idx = pos("GEN");
        // generated .cpp becomes an extra compile unit of the dependent
        let gen_unit = pos("CXX gen/out.cpp");
        assert!(gen_idx < gen_unit, "generation must precede compilation");
        // gen node's key hashes the command
        let gen_node = &plan.nodes[gen_idx];
        assert_eq!(gen_node.input_files, [PathBuf::from("tpl.txt")]);
        assert_eq!(gen_node.output_files.len(), 2);

        // app's compile units include -Igen from the custom target's includes
        let app_compile = &plan.nodes[plan
            .nodes
            .iter()
            .position(|n| n.label.contains("src/main.cpp"))
            .unwrap()];
        assert!(
            app_compile.args.contains(&"-Igen".to_owned()),
            "args: {:?}",
            app_compile.args
        );
        // compile units depend on the generation node
        assert!(app_compile.deps.contains(&gen_idx));
    }

    #[test]
    fn expand_sources_supports_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.cpp", "");
        write(dir.path(), "src/fmt.cc", "");
        write(dir.path(), "src/gen/keep.cc", "");

        let sources =
            expand_sources(dir.path(), &["src/**.cc", "!src/fmt.cc"].map(String::from)).unwrap();
        assert_eq!(
            sources,
            [PathBuf::from("src/gen/keep.cc")]
        );

        // directory-level exclusions
        let sources = expand_sources(
            dir.path(),
            &["src/**", "!src/fmt.cc", "!src/gen/**"].map(String::from),
        )
        .unwrap();
        assert_eq!(sources, [PathBuf::from("src/main.cpp")]);
    }

    #[test]
    fn exclusion_only_pattern_list_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/main.cpp", "");
        let err = expand_sources(dir.path(), &["!src/**".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("no source include patterns"), "got: {err}");
    }

    #[test]
    fn private_includes_are_not_propagated() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "cbuild.toml", r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "static"
sources = ["lib/**.cpp"]
includes = ["include"]
private-includes = ["internal"]
"#);
        write(dir.path(), "src/main.cpp", "");
        write(dir.path(), "lib/core.cpp", "");

        let (resolved, tc) = fixture_load(dir.path());
        let plan = graph_plan(&resolved, dir.path(), &tc, "app", "debug").unwrap();

        // app's compile unit gets only core's public include
        let app = plan.nodes.iter().find(|n| n.label.contains("src/main.cpp")).unwrap();
        assert!(app.args.contains(&"-Iinclude".to_owned()), "{:?}", app.args);
        assert!(
            !app.args.contains(&"-Iinternal".to_owned()),
            "private include must not leak: {:?}",
            app.args
        );

        // core's own units get both
        let core = plan.nodes.iter().find(|n| n.label.contains("lib/core.cpp")).unwrap();
        assert!(core.args.contains(&"-Iinclude".to_owned()));
        assert!(core.args.contains(&"-Iinternal".to_owned()));
    }

    #[test]
    fn private_links_reach_own_link_only() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "cbuild.toml", r#"
[project]
name = "demo"
default-target = "app"

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["core"]

[target.core]
type = "static"
sources = ["lib/**.cpp"]
private-links = ["m"]
"#);
        write(dir.path(), "src/main.cpp", "");
        write(dir.path(), "lib/core.cpp", "");

        let (resolved, tc) = fixture_load(dir.path());
        let plan = graph_plan(&resolved, dir.path(), &tc, "app", "debug").unwrap();
        // static lib's private links surface at the final link (LINK_ONLY)
        let link = plan.nodes.last().unwrap();
        assert!(link.args.contains(&"-lm".to_owned()), "{:?}", link.args);
    }
}
