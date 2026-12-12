//! Incremental update logic for cbuild.toml configuration.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::{Config, Profile};
use crate::cmake::parse_cmake;
use crate::makefile::parse_makefile;
use crate::scan_project::InferredTarget;

/// Update configuration by merging inferred targets with existing config.
pub fn update_config(
    _root: &Path,
    config: &mut Config,
    inferred: &[InferredTarget],
) -> Result<()> {
    // Update profiles from inferred targets (e.g., detect C++ standard)
    update_profiles_from_inferred(config, inferred);

    // Update or create targets
    let mut existing_targets: BTreeMap<_, _> = config.target
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    for inferred in inferred {
        let existing = existing_targets.get(&inferred.name);
        let merged = merge_target(existing, inferred);
        existing_targets.insert(inferred.name.clone(), merged);
    }

    // Update config with merged targets
    config.target = existing_targets;

    Ok(())
}

/// Update profiles based on inferred targets (e.g., C++ standard)
fn update_profiles_from_inferred(config: &mut Config, inferred: &[InferredTarget]) {
    let _max_cxx_std: Option<String> = None;
    let _max_c_std: Option<String> = None;

    for _target in inferred {
        // Infer C++ standard from target (could be enhanced to detect from source)
        // For now, just ensure profiles have reasonable defaults
    }

    // Ensure debug and release profiles exist with good defaults
    config.profile.entry("debug".to_string()).or_insert_with(|| Profile {
        c_standard: None,
        cxx_standard: Some(crate::config::CxxStandard::Cxx17),
        flags: vec!["-O0".to_string(), "-g".to_string(), "-Wall".to_string()],
        link_flags: Vec::new(),
        defines: Vec::new(),
    });

    config.profile.entry("release".to_string()).or_insert_with(|| Profile {
        c_standard: None,
        cxx_standard: Some(crate::config::CxxStandard::Cxx17),
        flags: vec!["-O2".to_string(), "-DNDEBUG".to_string()],
        link_flags: vec![],
        defines: vec!["NDEBUG".to_string()],
    });
}

/// Merge inferred target with existing target definition
fn merge_target(
    existing: Option<&crate::config::TargetDef>,
    inferred: &crate::scan_project::InferredTarget,
) -> crate::config::TargetDef {
    use crate::config::TargetDef;
    use crate::scan_project::InferredTargetType;

    let Some(existing) = existing.cloned() else {
        // No existing target, create new one
        return create_target_from_inferred(inferred);
    };

    // If inferred wants an executable but existing is a library, convert.
    if inferred.target_type == InferredTargetType::Executable
        && matches!(existing, TargetDef::Static(_) | TargetDef::Shared(_))
        && let TargetDef::Static(t) | TargetDef::Shared(t) = &existing {
            let mut t = t.clone();
            merge_sources(&mut t, inferred);
            let sources = t.sources;
            let includes = t.includes;
            let defines = t.defines;
            let links = t.links;
            let deps = t.deps;
            let abi_version = t.abi_version;
            let warnings = t.warnings;
            let test = t.test;
            return TargetDef::Executable(crate::config::CompileTarget {
                sources,
                includes,
                defines,
                links,
                deps,
                abi_version,
                warnings,
                test,
                ..Default::default()
            });
        }

    match &existing {
        TargetDef::Executable(_) | TargetDef::Static(_) | TargetDef::Shared(_) => {
            // Merge into a clone of the inner compile target, keep existing whole.
            let mut merged = existing.compile().unwrap().clone();
            merge_sources(&mut merged, inferred);
            existing
        }
        TargetDef::Interface(t) => {
            // Interface targets don't have sources, just merge includes/defines
            let mut result = t.clone();
            for inc in &inferred.includes {
                let inc_str = inc.to_string_lossy().to_string();
                if !result.includes.contains(&inc_str) {
                    result.includes.push(inc_str);
                }
            }
            for def in &inferred.defines {
                if !result.defines.contains(def) {
                    result.defines.push(def.clone());
                }
            }
            TargetDef::Interface(result)
        }
        TargetDef::Custom(t) => {
            // Custom targets - merge outputs if they match
            let mut result = t.clone();
            for out in &inferred.sources {
                let out_str = out.to_string_lossy().to_string();
                if !result.outputs.contains(&out_str) {
                    result.outputs.push(out_str);
                }
            }
            TargetDef::Custom(result)
        }
    }
}

/// Merge inferred sources/includes/defines/deps into a compile target.
fn merge_sources(t: &mut crate::config::CompileTarget, inferred: &InferredTarget) {
    for src in &inferred.sources {
        let src_str = src.to_string_lossy().to_string();
        if !t.sources.contains(&src_str) {
            t.sources.push(src_str);
        }
    }
    for inc in &inferred.includes {
        let inc_str = inc.to_string_lossy().to_string();
        if !t.includes.contains(&inc_str) {
            t.includes.push(inc_str);
        }
    }
    for def in &inferred.defines {
        if !t.defines.contains(def) {
            t.defines.push(def.clone());
        }
    }
    for dep in &inferred.dependencies {
        if !t.deps.contains(dep) {
            t.deps.push(dep.clone());
        }
    }
}

/// Create new target from inferred target
fn create_target_from_inferred(inferred: &InferredTarget) -> crate::config::TargetDef {
    use crate::config::{CompileTarget, TargetDef, WarningLevel};
    use crate::scan_project::InferredTargetType;

    let sources: Vec<String> = inferred.sources
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    let includes: Vec<String> = inferred.includes
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    let compile_target = CompileTarget {
        sources,
        includes,
        defines: inferred.defines.clone(),
        links: Vec::new(),
        deps: inferred.dependencies.clone(),
        abi_version: None,
        warnings: WarningLevel::Basic,
        test: false,
        ..Default::default()
    };

    match inferred.target_type {
        InferredTargetType::Executable => TargetDef::Executable(compile_target),
        InferredTargetType::StaticLibrary => TargetDef::Static(compile_target),
        InferredTargetType::SharedLibrary => TargetDef::Shared(compile_target),
        InferredTargetType::InterfaceLibrary => TargetDef::Interface(crate::config::CompileTarget {
            sources: Vec::new(),
            includes: inferred.includes.iter().map(|p| p.to_string_lossy().to_string()).collect(),
            defines: inferred.defines.clone(),
            links: Vec::new(),
            deps: Vec::new(),
            abi_version: None,
            warnings: WarningLevel::Basic,
            test: false,
            ..Default::default()
        }),
    }
}

/// Full project initialization/update workflow
pub fn run_init(
    root: &Path,
    update: bool,
    from_cmake: bool,
    from_makefile: bool,
    name: Option<String>,
) -> Result<()> {
    use crate::config::load;
    use crate::scan_project::scan_project;

    let manifest_path = root.join("cbuild.toml");
    let existing_config = if manifest_path.exists() {
        Some(load(root)?)
    } else {
        None
    };

    // Determine project name
    let project_name = name.unwrap_or_else(|| {
        root.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("app")
            .to_string()
    });

    let config = if let (true, Some(existing_resolved)) = (update, existing_config) {
        // Update existing config
        let mut existing = existing_resolved;

        // Scan project structure
        let inferred = scan_project(root)?;
        update_config(root, &mut existing.config, &inferred)?;
        existing.config
    } else if from_cmake {
        // Import from CMake: single-dir projects get one cbuild.toml,
        // multi-dir projects get a workspace with per-directory members.
        let cmake_path = root.join("CMakeLists.txt");
        if !cmake_path.exists() {
            anyhow::bail!("CMakeLists.txt not found");
        }
        let cmake_project = parse_cmake(&cmake_path)?;
        let multi_dir = cmake_project.targets.iter()
            .map(|t| t.dir.clone())
            .collect::<std::collections::HashSet<_>>()
            .len() > 1;
        if multi_dir {
            let written = convert_cmake_to_workspace(&cmake_project, root, &project_name)?;
            for w in &written {
                println!("wrote {}", w.display());
            }
            println!(
                "next steps:\n  cbuild build\n  (migrated {} targets across {} dirs; review generated configs)",
                cmake_project.targets.len(), written.len()
            );
            return Ok(());
        }
        let mut config = Config::default();
        config.project.name = project_name.clone();
        // Convert CMake project to cbuild config
        convert_cmake_to_config(cmake_project, config, &project_name.clone())?
    } else if from_makefile {
        // Import from Makefile
        let makefile_path = root.join("Makefile");
        if !makefile_path.exists() {
            anyhow::bail!("Makefile not found");
        }
        let makefile_project = parse_makefile(&makefile_path)?;
        let mut config = Config::default();
        config.project.name = project_name.clone();
        // Convert Makefile project to cbuild config
        convert_makefile_to_config(makefile_project, config, &project_name.clone())?
    } else {
        // Auto-detect from source structure
        let inferred = scan_project(root)?;
        let mut config = Config::default();
        config.project.name = project_name.clone();

        for inferred_target in inferred {
            let target_def = create_target_from_inferred(&inferred_target);
            config.target.insert(inferred_target.name.clone(), target_def);
        }

        // Set default target: prefer the largest executable
        config.project.default_target = Some(pick_default_target(&config));

        // Empty project: fall back to the scaffold template so the user
        // always gets a buildable configuration.
        if config.target.is_empty() {
            scaffold(root, &project_name)?;
            return Ok(());
        }

        config
    };

    // Write manifest (manual target serialization: serde internally-tagged
    // enums do not round-trip through TOML)
    let mut out = String::new();
    out.push_str("[project]
");
    out.push_str(&toml::to_string_pretty(&config.project)?);
    if let Some(tc) = config.toolchain.c.or_else(|| config.toolchain.cxx.clone()) {
        let _ = tc; // toolchain rarely set; skip detailed serialization
    }
    for (name, profile) in &config.profile {
        out.push_str(&format!("\n[profile.{}]\n", name));
        out.push_str(&toml::to_string_pretty(profile)?);
    }
    for (name, def) in &config.target {
        let (kind, body): (&str, String) = match def {
            crate::config::TargetDef::Executable(t)
            | crate::config::TargetDef::Static(t)
            | crate::config::TargetDef::Shared(t)
            | crate::config::TargetDef::Interface(t) => {
                let kind = match def {
                    crate::config::TargetDef::Executable(_) => "executable",
                    crate::config::TargetDef::Static(_) => "static",
                    crate::config::TargetDef::Shared(_) => "shared",
                    _ => "interface",
                };
                (kind, toml::to_string_pretty(t)?)
            }
            crate::config::TargetDef::Custom(t) => {
                ("custom", toml::to_string_pretty(t)?)
            }
        };
        out.push_str(&format!("\n[target.{}]\ntype = \"{}\"\n{}", name, kind, body));
    }

    fs::write(&manifest_path, out)
        .with_context(|| format!("failed to write {}", manifest_path.display()))?;

    // Create src directory if it doesn't exist
    fs::create_dir_all(root.join("src"))?;

    // Create default main.cpp if it doesn't exist
    let main_cpp = root.join("src/main.cpp");
    if !main_cpp.exists() {
        fs::write(&main_cpp, INITIAL_MAIN)?;
    }

    println!(
        "cbuild.toml {} in {}",
        if update { "updated" } else { "created" },
        root.display()
    );
    println!("next steps:");
    println!("  cbuild build");

    Ok(())
}

/// Map a CMake C++ standard value ("20", "c++20", "17") to CxxStandard.
fn parse_cxx_standard(std: &str) -> Option<crate::config::CxxStandard> {
    use crate::config::CxxStandard;
    let digits = std.trim_start_matches("c++");
    Some(match digits {
        "98" => CxxStandard::Cxx98,
        "11" => CxxStandard::Cxx11,
        "14" => CxxStandard::Cxx14,
        "17" => CxxStandard::Cxx17,
        "20" => CxxStandard::Cxx20,
        "23" => CxxStandard::Cxx23,
        "26" => CxxStandard::Cxx26,
        _ => return None,
    })
}

/// Choose the most representative default target: largest executable first.
fn pick_default_target(config: &Config) -> String {
    let mut exes: Vec<(&String, usize)> = config.target.iter()
        .filter(|(_, d)| matches!(d, crate::config::TargetDef::Executable(_)))
        .map(|(k, d)| (k, d.compile().map(|c| c.sources.len()).unwrap_or(0)))
        .collect();
    exes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    if let Some((name, _)) = exes.first() {
        return (*name).clone();
    }
    config.target.keys().next().cloned().unwrap_or_else(|| "app".to_owned())
}

/// Convert CMake project to cbuild config.
///
/// `target_link_libraries` entries matching other migrated target names
/// become `deps`; the rest stay as `-l` links. PUBLIC/PRIVATE visibility
/// maps to propagated vs own-only includes/links.
fn convert_cmake_to_config(
    cmake: crate::cmake::CMakeProject,
    mut config: Config,
    project_name: &str,
) -> Result<Config> {
    use crate::config::{CompileTarget, TargetDef, WarningLevel};
    use crate::cmake::CMakeTargetType;

    // CMake's own project() name takes precedence over the directory name.
    if let Some(cmake_name) = cmake.name {
        config.project.name = project_name_from(&cmake_name);
    } else {
        config.project.name = project_name.to_string();
    }
    if let Some(version) = cmake.version {
        config.project.version = version;
    }

    // Set C++ standard from CMake
    if let Some(std) = cmake.cxx_standard
        && let Some(cxx_std) = parse_cxx_standard(&std) {
            let profile = config.profile.entry("debug".to_string()).or_default();
            profile.cxx_standard = Some(cxx_std);
        }

    // Global include directories
    let global_includes: Vec<String> = cmake.include_directories.iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();

    // Map target name -> definition for dep resolution.
    let by_name: std::collections::HashMap<&str, &crate::cmake::CMakeTarget> =
        cmake.targets.iter().map(|t| (t.name.as_str(), t)).collect();

    // Per-directory grouping for workspace output.
    let mut by_dir: std::collections::BTreeMap<PathBuf, Vec<&crate::cmake::CMakeTarget>> =
        std::collections::BTreeMap::new();
    for t in &cmake.targets {
        let d = t.dir.strip_prefix("./").unwrap_or(&t.dir).to_path_buf();
        by_dir.entry(d).or_default().push(t);
    }

    // A links entry that names another migrated target is a dependency.
    let is_dep = |lib: &str, self_name: &str| -> bool {
        by_name.contains_key(lib) && lib != self_name
    };

    for (dir, dir_targets) in &by_dir {
        let _dir = dir.strip_prefix("./").unwrap_or(dir);
        for cmake_target in dir_targets {
            let sources: Vec<String> = cmake_target.sources.iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();

            let mut includes: Vec<String> = cmake_target.include_directories.iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            for inc in &global_includes {
                if !includes.contains(inc) {
                    includes.push(inc.clone());
                }
            }
            let private_includes: Vec<String> = cmake_target.private_include_directories.iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();

            let defines: Vec<String> = cmake_target.compile_definitions.iter()
                .map(|(k, v)| match v {
                    Some(val) => format!("{k}={val}"),
                    None => k.clone(),
                })
                .collect();

            // Deps from links referencing other targets; rest are -l links.
            let mut deps = Vec::new();
            let mut links = Vec::new();
            for lib in &cmake_target.link_libraries {
                if is_dep(lib, &cmake_target.name) {
                    // Cross-directory deps get `dir/pkg` qualified later;
                    // here record the bare target name.
                    deps.push(lib.clone());
                } else {
                    links.push(lib.clone());
                }
            }
            let mut private_links = Vec::new();
            for lib in &cmake_target.private_link_libraries {
                if is_dep(lib, &cmake_target.name) {
                    deps.push(lib.clone());
                } else {
                    private_links.push(lib.clone());
                }
            }

            let compile_target = CompileTarget {
                flags: cmake_target.flags.clone(),
                cxx_standard: cmake_target.cxx_standard.as_deref()
                    .and_then(parse_cxx_standard),
                sources,
                includes,
                private_includes,
                defines,
                links,
                private_links,
                deps,
                abi_version: None,
                warnings: WarningLevel::Basic,
                test: false,
                ..Default::default()
            };

            let target_def = match cmake_target.target_type {
                CMakeTargetType::Executable => TargetDef::Executable(compile_target),
                CMakeTargetType::StaticLibrary => TargetDef::Static(compile_target),
                CMakeTargetType::SharedLibrary | CMakeTargetType::ModuleLibrary => {
                    TargetDef::Shared(compile_target)
                }
                CMakeTargetType::InterfaceLibrary => TargetDef::Interface(compile_target),
                CMakeTargetType::Unknown => continue,
            };

            config.target.insert(cmake_target.name.clone(), target_def);
        }
    }

    // Set default target: prefer the executable with the most sources.
    config.project.default_target = Some(pick_default_target(&config));

    Ok(config)
}

/// Convert CMake project to cbuild workspace: emits a root `cbuild.toml`
/// with `[workspace]` and one member `cbuild.toml` per directory that has
/// targets. Returns the list of written files.
fn convert_cmake_to_workspace(
    cmake: &crate::cmake::CMakeProject,
    root: &Path,
    project_name: &str,
) -> Result<Vec<PathBuf>> {
    // Reuse the flat conversion to get all targets, then regroup.
    let flat = convert_cmake_to_config(
        crate::cmake::CMakeProject {
            name: cmake.name.clone(),
            version: cmake.version.clone(),
            cxx_standard: cmake.cxx_standard.clone(),
            targets: cmake.targets.clone(),
            include_directories: cmake.include_directories.clone(),
            compile_definitions: cmake.compile_definitions.clone(),
            link_libraries: cmake.link_libraries.clone(),
        },
        Config::default(),
        project_name,
    )?;

    // Group by the definition directory recorded on each target.
    let dir_of: std::collections::HashMap<&str, &Path> =
        cmake.targets.iter().map(|t| (t.name.as_str(), t.dir.as_path())).collect();

    let mut by_dir: std::collections::BTreeMap<String, Vec<(String, crate::config::TargetDef)>> =
        std::collections::BTreeMap::new();
    for (name, def) in &flat.target {
        let dir = dir_of.get(name.as_str())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_owned());
        by_dir.entry(dir).or_default().push((name.clone(), def.clone()));
    }

    // Package name per directory: the relative dir path itself.
    let pkg_of_dir = |dir: &str| -> String {
        let dir = dir.trim_start_matches("./");
        if dir == "." || dir.is_empty() {
            project_name.to_string()
        } else {
            dir.to_string()
        }
    };

    // Rewrite deps: bare target names -> "pkg/target" using the target's dir.
    let target_pkg: std::collections::HashMap<String, String> = flat.target.keys().map(|name| {
            let dir = dir_of.get(name.as_str())
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|| ".".to_owned());
            (name.clone(), pkg_of_dir(&dir))
        })
        .collect();

    let mut written = Vec::new();

    // Single-dir project: one cbuild.toml, no workspace.
    if by_dir.len() == 1 {
        let (dir, targets) = by_dir.iter().next().unwrap();
        let mut config = Config::default();
        config.project.name = project_name_from(&flat.project.name);
        config.project.version = flat.project.version.clone();
        config.project.default_target = flat.project.default_target.clone();
        config.profile = flat.profile.clone();
        for (name, def) in targets {
            let mut def = def.clone();
            for dep in def.deps_mut() {
                if target_pkg.contains_key(dep) {
                    // same-dir dep stays bare (single package)
                    let _ = target_pkg.get(dep);
                }
            }
            config.target.insert(name.clone(), def);
        }
        let path = root.join("cbuild.toml");
        // member-relative: strip dir prefix from paths
        let member_root = if dir == "." { root.to_path_buf() } else { root.join(dir) };
        write_config_member(&config, &member_root, dir)?;
        written.push(path);
        return Ok(written);
    }

    // Multi-dir: root workspace + per-dir members.
    let root_config = Config {
        workspace: Some(crate::config::Workspace {
            members: by_dir.keys().cloned().collect(),
        }),
        profile: flat.profile.clone(),
        project: crate::config::Project {
            name: project_name_from(&flat.project.name),
            version: flat.project.version.clone(),
            default_target: flat.project.default_target.clone()
                .map(|dt| {
                    let pkg = target_pkg.get(&dt).cloned().unwrap_or_default();
                    format!("{pkg}/{dt}")
                }),
        },
        ..Config::default()
    };

    let root_path = root.join("cbuild.toml");
    fs::write(&root_path, toml::to_string_pretty(&root_config)?)?;
    written.push(root_path);

    for (dir, targets) in &by_dir {
        let member_dir = if dir == "." { root.to_path_buf() } else { root.join(dir) };
        fs::create_dir_all(&member_dir)?;
        let mut member_config = Config::default();
        member_config.project.name = pkg_of_dir(dir);
        for (name, def) in targets {
            let mut def = def.clone();
            // deps to targets in OTHER dirs become cross-package; same-dir stay bare
            for dep in def.deps_mut() {
                if let Some(dep_pkg) = target_pkg.get(dep)
                    && dep_pkg != &pkg_of_dir(dir) {
                        *dep = format!("{dep_pkg}/{dep}");
                    }
            }
            member_config.target.insert(name.clone(), def);
        }
        let path = member_dir.join("cbuild.toml");
        write_config_member(&member_config, &member_dir, dir)?;
        written.push(path);
    }

    Ok(written)
}

/// Serialize a member config, stripping the project header when it is a
/// pure workspace member (name only).
fn write_config_member(config: &Config, member_root: &Path, _dir: &str) -> Result<()> {
    let text = toml::to_string_pretty(config)?;
    fs::write(member_root.join("cbuild.toml"), text)?;
    Ok(())
}

/// Convert Makefile project to cbuild config
fn convert_makefile_to_config(
    makefile: crate::makefile::MakefileProject,
    mut config: Config,
    project_name: &str,
) -> Result<Config> {
    use crate::config::{CompileTarget, TargetDef, WarningLevel};

    config.project.name = project_name.to_string();

    let _cflags = makefile.variables.get("CFLAGS").cloned().unwrap_or_default();
    let _cxxflags = makefile.variables.get("CXXFLAGS").cloned().unwrap_or_default();
    let ldflags = makefile.variables.get("LDFLAGS").cloned().unwrap_or_default();

    // Build an object -> source mapping from object rules (main.o: main.c)
    let mut obj_to_src: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for make_target in &makefile.targets {
        if !make_target.is_object_target() {
            continue;
        }
        for dep in &make_target.dependencies {
            if dep.ends_with(".c") || dep.ends_with(".cpp")
                || dep.ends_with(".cc") || dep.ends_with(".cxx") {
                obj_to_src.insert(make_target.name.clone(), dep.clone());
                break;
            }
        }
        // Also extract from compile commands (-c $< patterns)
        if !obj_to_src.contains_key(&make_target.name) {
            for cmd in &make_target.commands {
                for part in cmd.split_whitespace() {
                    if part.ends_with(".c") || part.ends_with(".cpp")
                        || part.ends_with(".cc") || part.ends_with(".cxx") {
                        obj_to_src.insert(make_target.name.clone(), part.to_string());
                        break;
                    }
                }
                if obj_to_src.contains_key(&make_target.name) {
                    break;
                }
            }
        }
    }

    // Convert targets
    for make_target in &makefile.targets {
        if make_target.is_phony || make_target.is_pattern || make_target.is_object_target() {
            continue;
        }

        if !make_target.is_executable_target() && !make_target.is_library_target() {
            continue;
        }

        let target_type = if make_target.is_library_target() {
            if make_target.name.ends_with(".so") { "shared" } else { "static" }
        } else {
            "executable"
        };

        // Extract sources: direct source deps, or .o deps resolved via
        // the object -> source mapping
        let mut sources: Vec<String> = Vec::new();
        for dep in &make_target.dependencies {
            if dep.ends_with(".c") || dep.ends_with(".cpp")
                || dep.ends_with(".cc") || dep.ends_with(".cxx") {
                sources.push(dep.clone());
            } else if let Some(src) = obj_to_src.get(dep) {
                sources.push(src.clone());
            }
        }

        // If still no sources, check commands
        if sources.is_empty() {
            sources = make_target.commands.iter()
                .flat_map(|cmd| cmd.split_whitespace())
                .filter(|part| part.ends_with(".c") || part.ends_with(".cpp")
                    || part.ends_with(".cc") || part.ends_with(".cxx"))
                .map(|s| s.to_string())
                .collect();
        }

        if sources.is_empty() {
            continue; // Skip targets without identifiable sources
        }

        let compile_target = CompileTarget {
            sources,
            includes: vec![".".to_string()],
            defines: Vec::new(),
            links: if !ldflags.is_empty() { vec![ldflags.clone()] } else { Vec::new() },
            deps: Vec::new(),
            abi_version: None,
            warnings: WarningLevel::Basic,
            test: false,
            ..Default::default()
        };

        let target_def = match target_type {
            "executable" => TargetDef::Executable(compile_target),
            "static" => TargetDef::Static(compile_target),
            "shared" => TargetDef::Shared(compile_target),
            _ => continue,
        };

        config.target.insert(make_target.name.clone(), target_def);
    }

    // Set default target: prefer an executable, fall back to the first target.
    if config.project.default_target.is_none() {
        let exe = config.target.iter()
            .find(|(_, d)| matches!(d, TargetDef::Executable(_)))
            .map(|(k, _)| k.clone());
        config.project.default_target = Some(
            exe.or_else(|| config.target.keys().next().cloned()).unwrap_or_default(),
        );
    }

    Ok(config)
}

/// Extract a valid project name from a raw directory name.
pub fn project_name_from(raw: &str) -> String {
    let name: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() || name.chars().all(|c| c == '_') {
        "app".to_owned()
    } else {
        name
    }
}

/// Write cbuild.toml + src/main.cpp into `dir` (created if needed).
pub fn scaffold(dir: &Path, name: &str) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    fs::write(dir.join("cbuild.toml"), initial_manifest(name))
        .with_context(|| format!("failed to write {}/cbuild.toml", dir.display()))?;
    fs::create_dir_all(dir.join("src")).context("failed to create src/")?;
    fs::write(dir.join("src/main.cpp"), INITIAL_MAIN)
        .with_context(|| format!("failed to write {}/src/main.cpp", dir.display()))?;
    Ok(())
}

fn initial_manifest(name: &str) -> String {
    format!(
        r#"[project]
name = "{name}"
version = "0.1.0"
default-target = "app"

[profile.debug]
cxx-standard = "c++17"
flags = ["-O0", "-g", "-Wall"]

[profile.release]
cxx-standard = "c++17"
flags = ["-O2", "-DNDEBUG"]

[target.app]
type = "executable"
sources = ["src/**.cpp"]
"#
    )
}

const INITIAL_MAIN: &str = r#"#include <cstdio>

int main() {
    std::puts("hello from cbuild");
    return 0;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn scaffold_creates_project_files() {
        let dir = tempdir().unwrap();
        scaffold(dir.path(), "demo").unwrap();
        assert!(dir.path().join("cbuild.toml").is_file());
        assert!(dir.path().join("src/main.cpp").is_file());
        let manifest = fs::read_to_string(dir.path().join("cbuild.toml")).unwrap();
        assert!(manifest.contains(r#"name = "demo""#));
    }

    #[test]
    fn test_run_init_new_project() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        run_init(root, false, false, false, None).unwrap();

        assert!(root.join("cbuild.toml").exists());
        assert!(root.join("src/main.cpp").exists());

        let content = fs::read_to_string(root.join("cbuild.toml")).unwrap();
        assert!(content.contains("name ="));
        assert!(content.contains("type = \"executable\""));
    }

    #[test]
    fn test_run_init_update_existing() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        // Create initial config
        run_init(root, false, false, false, None).unwrap();

        // Add a new source file in a new directory
        fs::create_dir_all(root.join("lib")).unwrap();
        fs::write(root.join("lib/new.cpp"), "int new_func() { return 1; }\n").unwrap();
        fs::write(root.join("lib/new.h"), "#pragma once\nint new_func();\n").unwrap();

        // Update config
        run_init(root, true, false, false, None).unwrap();

        let content = fs::read_to_string(root.join("cbuild.toml")).unwrap();
        assert!(content.contains("new.cpp"));
    }

    #[test]
    fn test_run_init_from_cmake() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        fs::write(root.join("CMakeLists.txt"), r#"
cmake_minimum_required(VERSION 3.10)
project(TestProject VERSION 1.0.0 LANGUAGES CXX)

add_executable(myapp src/main.cpp)
add_library(mylib STATIC src/lib.cpp)
"#).unwrap();

        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.cpp"), "int main() { return 0; }\n").unwrap();
        fs::write(root.join("src/lib.cpp"), "int lib() { return 42; }\n").unwrap();

        run_init(root, false, true, false, None).unwrap();

        let content = fs::read_to_string(root.join("cbuild.toml")).unwrap();
        assert!(content.contains("myapp"));
        assert!(content.contains("mylib"));
    }

    #[test]
    fn test_run_init_from_makefile() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        fs::write(root.join("Makefile"), r#"
CC = gcc
CFLAGS = -Wall -O2

all: myapp

myapp: main.o utils.o
	$(CC) -o $@ $^

main.o: main.c
	$(CC) $(CFLAGS) -c $< -o $@

utils.o: utils.c
	$(CC) $(CFLAGS) -c $< -o $@

clean:
	rm -f *.o myapp

.PHONY: all clean
"#).unwrap();

        fs::write(root.join("main.c"), "int main() { return 0; }\n").unwrap();
        fs::write(root.join("utils.c"), "int utils() { return 1; }\n").unwrap();

        run_init(root, false, false, true, None).unwrap();

        let content = fs::read_to_string(root.join("cbuild.toml")).unwrap();
        assert!(content.contains("myapp"));
    }
}
