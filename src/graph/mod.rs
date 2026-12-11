use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use globset::GlobBuilder;

pub mod fingerprint;

use crate::config::{self, Config, Profile, Resolved, TargetDef};
use crate::toolchain::Toolchain;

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
}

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

    for name in &order {
        if matches!(config.target[name], TargetDef::Custom(_)) {
            bail!("custom target `{name}` is not supported yet (Step 8)");
        }
    }

    // Includes/defines inherited from dependencies (public propagation).
    let mut inherited: BTreeMap<&str, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for name in &order {
        let def = &config.target[name];
        let mut includes = Vec::new();
        let mut defines = Vec::new();
        for dep in def.deps() {
            if let Some(dep_compile) = config.target[dep.as_str()].compile() {
                includes.extend(dep_compile.includes.iter().cloned());
                defines.extend(dep_compile.defines.iter().cloned());
            }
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

    for name in &order {
        let def = &config.target[name];

        let (sources, warnings, own_includes, own_defines) = match def {
            TargetDef::Executable(t) | TargetDef::Static(t) | TargetDef::Shared(t) => {
                let sources = expand_sources(root, &t.sources).with_context(|| {
                    format!("target `{name}`: failed to expand sources")
                })?;
                (Some(sources), t.warnings, &t.includes, &t.defines)
            }
            TargetDef::Interface(_) => (None, config::WarningLevel::Basic, &Vec::new(), &Vec::new()),
            TargetDef::Custom(_) => unreachable!("rejected above"),
        };

        let mut compile_nodes = Vec::new();
        if let Some(sources) = sources {
            if sources.is_empty() {
                bail!("target `{name}` matched no source files");
            }
            let is_shared = matches!(def, TargetDef::Shared(_));
            let obj_dir = build_dir.join("obj").join(name);
            dirs.push(obj_dir.clone());

            let mut flags = profile.flags.clone();
            if is_shared {
                flags.push("-fPIC".to_owned());
            }
            let (dep_includes, dep_defines) = &inherited[name.as_str()];

            for source in &sources {
                let obj = obj_dir.join(source).with_extension("o");
                let dep_out = obj.with_extension("d");
                let is_c = source.extension().is_some_and(|ext| ext == "c");
                let std_flag = if is_c {
                    profile.c_standard.map(|s| s.flag())
                } else {
                    profile.cxx_standard.map(|s| s.flag())
                };
                let program = if is_c { tc.cc.clone() } else { tc.cxx.clone() };

                let mut unit_includes = own_includes.clone();
                unit_includes.extend(dep_includes.iter().cloned());
                let mut unit_defines = own_defines.clone();
                unit_defines.extend(dep_defines.iter().cloned());
                unit_defines.extend(profile.defines.iter().cloned());

                let args = Toolchain::compile_args(
                    std_flag,
                    &flags,
                    warnings,
                    &dedup(unit_includes),
                    &dedup(unit_defines),
                    source,
                    &obj,
                    &obj.with_extension("d"),
                );
                nodes.push(Node {
                    label: format!(
                        "{} {}",
                        if is_c { "CC" } else { "CXX" },
                        source.display()
                    ),
                    key: fingerprint::key_for(&program, &args),
                    program,
                    args,
                    deps: Vec::new(),
                    output: Some(obj),
                    source: Some(source.clone()),
                    dep_file: Some(dep_out),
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
                let mut args: Vec<String> =
                    compile_nodes.iter().map(|&i| node_output(&nodes[i])).collect();
                args.extend(profile.link_flags.iter().cloned());
                args.extend(closure_link_inputs(&order, name, config, &build_dir));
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
                    key: fingerprint::key_for(&tc.cxx, &args),
                    program: tc.cxx.clone(),
                    args,
                    deps,
                    output: Some(output),
                    source: None,
                    dep_file: None,
                });
                final_node.insert(name.as_str(), nodes.len() - 1);
            }
            TargetDef::Static(_) => {
                let output = build_dir.join(format!("lib{name}.a"));
                let mut args = vec!["rcs".to_owned(), output.display().to_string()];
                args.extend(compile_nodes.iter().map(|&i| node_output(&nodes[i])));
                nodes.push(Node {
                    label: format!("AR {}", output.display()),
                    key: fingerprint::key_for(&tc.ar, &args),
                    program: tc.ar.clone(),
                    args,
                    deps: compile_nodes,
                    output: Some(output),
                    source: None,
                    dep_file: None,
                });
                final_node.insert(name.as_str(), nodes.len() - 1);
            }
            TargetDef::Shared(t) => {
                let (filename, soname) = match &t.abi_version {
                    Some(abi) => (format!("lib{name}.so.{abi}"), format!("lib{name}.so.{abi}")),
                    None => (format!("lib{name}.so"), format!("lib{name}.so")),
                };
                let output = build_dir.join(&filename);
                let mut args: Vec<String> =
                    compile_nodes.iter().map(|&i| node_output(&nodes[i])).collect();
                args.push("-shared".to_owned());
                args.push(format!("-Wl,-soname,{soname}"));
                args.extend(profile.link_flags.iter().cloned());
                args.extend(closure_link_inputs(&order, name, config, &build_dir));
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
                    key: fingerprint::key_for(&tc.cxx, &args),
                    program: tc.cxx.clone(),
                    args,
                    deps,
                    output: Some(output),
                    source: None,
                    dep_file: None,
                });
                let link_idx = nodes.len() - 1;

                if t.abi_version.is_some() {
                    // Dev symlink lib<name>.so -> versioned soname file.
                    let symlink = build_dir.join(format!("lib{name}.so"));
                    let ln = crate::util::find_in_path("ln")
                        .context("`ln` not found (required for abi-versioned shared libraries)")?;
                    let args = vec![
                        "-sf".to_owned(),
                        filename,
                        symlink.display().to_string(),
                    ];
                    nodes.push(Node {
                        label: format!("LN {}", symlink.display()),
                        key: fingerprint::key_for(&ln, &args),
                        program: ln,
                        args,
                        deps: vec![link_idx],
                        output: Some(symlink),
                        source: None,
                        dep_file: None,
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
            TargetDef::Shared(_) => {
                inputs.push(build_dir.join(format!("lib{name}.so")).display().to_string())
            }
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
    values.into_iter().filter(|v| seen.insert(v.clone())).collect()
}

/// Expand source patterns (relative to `root`) into a sorted, deduplicated
/// list of project-relative paths.
pub fn expand_sources(root: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files);

    let mut matchers = Vec::new();
    for pattern in patterns {
        let rewritten = rewrite_recursive(pattern);
        let glob = GlobBuilder::new(&rewritten)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid glob pattern `{pattern}`"))?
            .compile_matcher();
        matchers.push(glob);
    }

    let mut matched = BTreeSet::new();
    for file in files {
        let rel = file.strip_prefix(root).unwrap();
        if matchers.iter().any(|m| m.is_match(rel)) {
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

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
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
            collect_files(root, &path, out);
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
        assert!(link.args.contains(&"-lm".to_owned()), "args: {:?}", link.args);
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

        let so = plan
            .nodes
            .iter()
            .find(|n| n.label.contains("SO "))
            .unwrap();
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
        assert!(err.contains("`abi-version` is only valid on `shared`"), "got: {err}");
    }
}
