//! Parallel DAG scheduler: ready-queue workers, fingerprint-driven
//! skipping, temp-file artifact installs, and cancellation semantics.
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, bail};

use crate::executor::{self, Job};
use crate::graph::{self, Plan};
use crate::state::State;

use super::BuildSummary;

const TMP_SUFFIX: &str = ".cbuild-tmp";

/// Shared scheduler state.
struct Shared {
    queue: Mutex<VecDeque<usize>>,
    cv: Condvar,
    remaining: Mutex<usize>,
    fingerprints: Mutex<Vec<Option<String>>>,
    counters: Mutex<BuildSummary>,
    failure: Mutex<Option<String>>,
    indegree: Mutex<Vec<usize>>,
}

impl Shared {
    fn stop_requested(&self, cancel: &AtomicBool) -> bool {
        self.failure.lock().unwrap().is_some() || cancel.load(Ordering::SeqCst)
    }
}

/// Execute the plan's DAG on `jobs` threads. Nodes whose fingerprint matches
/// stored state are skipped; running jobs write to temp files and rename on
/// success so an interrupted build never leaves a corrupt artifact that
/// would pass fingerprint checks.
pub fn run_dag(
    root: &Path,
    plan: &Plan,
    state: &State,
    jobs: usize,
    verbose: bool,
    cancel: &AtomicBool,
    cache_dir: Option<&Path>,
) -> Result<BuildSummary> {
    let n = plan.nodes.len();
    if n == 0 {
        return Ok(BuildSummary {
            rebuilt: 0,
            reused: 0,
            cached: 0,
        });
    }

    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let indegree: Vec<usize> = plan.nodes.iter().map(|node| node.deps.len()).collect();
    for (i, node) in plan.nodes.iter().enumerate() {
        for &d in &node.deps {
            dependents[d].push(i);
        }
    }

    let shared = Arc::new(Shared {
        queue: Mutex::new(VecDeque::from_iter(
            (0..n).filter(|&i| plan.nodes[i].deps.is_empty()),
        )),
        cv: Condvar::new(),
        remaining: Mutex::new(n),
        fingerprints: Mutex::new(vec![None; n]),
        counters: Mutex::new(BuildSummary {
            rebuilt: 0,
            reused: 0,
            cached: 0,
        }),
        failure: Mutex::new(None),
        indegree: Mutex::new(indegree),
    });

    let ctx = Ctx {
        root,
        plan,
        state,
        verbose,
        cancel,
    };
    std::thread::scope(|scope| {
        let dependents_ref = &dependents;
        let ctx_ref = &ctx;
        for _ in 0..jobs {
            let shared = &shared;
            scope.spawn(move || worker(ctx_ref, cache_dir, shared, dependents_ref));
        }

        // Wait for completion or an early stop.
        let mut remaining = shared.remaining.lock().unwrap();
        while *remaining > 0 {
            if shared.stop_requested(cancel) {
                break;
            }
            remaining = shared.cv.wait(remaining).unwrap();
        }
        shared.cv.notify_all();
    });

    if let Some(err) = shared.failure.lock().unwrap().take() {
        bail!("{err}");
    }
    if cancel.load(Ordering::SeqCst) {
        bail!("build interrupted");
    }
    let summary = *shared.counters.lock().unwrap();
    Ok(summary)
}

/// Read-only context shared by every worker.
struct Ctx<'a> {
    root: &'a Path,
    plan: &'a Plan,
    state: &'a State,
    verbose: bool,
    cancel: &'a AtomicBool,
}

fn worker(
    ctx: &Ctx,
    cache_dir: Option<&Path>,
    shared: &Shared,
    dependents: &[Vec<usize>],
) {
    loop {
        // Claim a ready node, or exit.
        let idx = {
            let mut queue = shared.queue.lock().unwrap();
            loop {
                if let Some(idx) = queue.pop_front() {
                    break Some(idx);
                }
                if *shared.remaining.lock().unwrap() == 0 {
                    break None;
                }
                if shared.stop_requested(ctx.cancel) {
                    break None;
                }
                queue = shared.cv.wait(queue).unwrap();
            }
        };
        let Some(idx) = idx else { return };

        if let Err(err) = process(idx, ctx, cache_dir, shared, dependents) {
            let mut failure = shared.failure.lock().unwrap();
            if failure.is_none() {
                *failure = Some(err.to_string());
            }
            shared.cv.notify_all();
            return;
        }
    }
}

fn process(
    idx: usize,
    ctx: &Ctx,
    cache_dir: Option<&Path>,
    shared: &Shared,
    dependents: &[Vec<usize>],
) -> Result<()> {
    let root = ctx.root;
    let node = &ctx.plan.nodes[idx];
    let entry = ctx.state.get(&node.key)?;
    let input_hashes: Vec<String> = {
        let fingerprints = shared.fingerprints.lock().unwrap();
        node.deps
            .iter()
            .map(|&d| fingerprints[d].clone().expect("dependency completed"))
            .collect()
    };

    let artifact_missing = node
        .output
        .as_ref()
        .map(|o| !root.join(o).exists())
        .unwrap_or(false)
        || (!node.output_files.is_empty()
            && node.output_files.iter().any(|o| !root.join(o).exists()));
    let effective = if artifact_missing {
        // Artifact deleted behind our back: force a rerun.
        None
    } else if !node.input_files.is_empty() {
        graph::fingerprint::files_input_hash(root, &node.key, &node.input_files, &input_hashes)
    } else {
        match (&node.source, &entry) {
            (Some(source), Some(entry)) => {
                graph::fingerprint::compile_input_hash(root, &node.key, source, &entry.dep_files)
            }
            _ => Some(graph::fingerprint::aggregate_input_hash(
                &node.key,
                &input_hashes,
            )),
        }
    };

    if let (Some(effective), Some(entry)) = (&effective, &entry)
        && *effective == entry.input_hash {
            shared.fingerprints.lock().unwrap()[idx] = Some(entry.input_hash.clone());
            shared.counters.lock().unwrap().reused += 1;
            finish(idx, shared, dependents);
            return Ok(());
        }

    // Stop before starting new work if a failure or cancellation is pending.
    if shared.stop_requested(ctx.cancel) {
        return Ok(());
    }

    // Compile-node cache: a fingerprint miss can still be served from the
    // artifact cache without invoking the compiler.
    if let (Some(cache_dir), Some(source)) = (cache_dir, &node.source)
        && let Some(obj) = &node.output
    {
        let tmp_obj = root.join(format!("{}.cbuild-tmp", obj.display()));
        if crate::cache::fetch(cache_dir, &node.key, &tmp_obj) {
            let final_obj = root.join(obj);
            std::fs::rename(&tmp_obj, &final_obj).with_context(|| {
                format!("failed to install cached {}", final_obj.display())
            })?;

            let dep_files = node
                .dep_file
                .as_ref()
                .and_then(|df| crate::scan::parse_depfile(&root.join(df)).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>();
            let hash = graph::fingerprint::compile_input_hash(
                root, &node.key, source, &dep_files,
            )
            .expect("source just hashed");
            ctx.state.put(
                &node.key,
                &crate::state::Entry {
                    input_hash: hash.clone(),
                    dep_files,
                },
            )?;
            shared.fingerprints.lock().unwrap()[idx] = Some(hash);
            shared.counters.lock().unwrap().cached += 1;
            finish(idx, shared, dependents);
            return Ok(());
        }
    }

    run_node(node, root, ctx.verbose)?;

    let hash = if !node.input_files.is_empty() {
        let hash =
            graph::fingerprint::files_input_hash(root, &node.key, &node.input_files, &input_hashes)
                .expect("inputs just hashed before running");
        ctx.state.put(
            &node.key,
            &crate::state::Entry {
                input_hash: hash.clone(),
                dep_files: Vec::new(),
            },
        )?;
        hash
    } else {
        match (&node.source, &node.dep_file) {
            (Some(source), Some(dep_file)) => {
                let dep_files = crate::scan::parse_depfile(&root.join(dep_file))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>();
                let hash =
                    graph::fingerprint::compile_input_hash(root, &node.key, source, &dep_files)
                        .expect("source just compiled");
                ctx.state.put(
                    &node.key,
                    &crate::state::Entry {
                        input_hash: hash.clone(),
                        dep_files,
                    },
                )?;
                if let (Some(cache_dir), Some(obj)) = (cache_dir, &node.output) {
                    let _ = crate::cache::store(cache_dir, &node.key, &root.join(obj));
                }
                hash
            }
            _ => {
                let hash = graph::fingerprint::aggregate_input_hash(&node.key, &input_hashes);
                ctx.state.put(
                    &node.key,
                    &crate::state::Entry {
                        input_hash: hash.clone(),
                        dep_files: Vec::new(),
                    },
                )?;
                hash
            }
        }
    };
    shared.fingerprints.lock().unwrap()[idx] = Some(hash);
    shared.counters.lock().unwrap().rebuilt += 1;
    finish(idx, shared, dependents);
    Ok(())
}

fn finish(idx: usize, shared: &Shared, dependents: &[Vec<usize>]) {
    let mut queue = shared.queue.lock().unwrap();
    let mut indegree = shared.indegree.lock().unwrap();
    for &dep in &dependents[idx] {
        indegree[dep] -= 1;
        if indegree[dep] == 0 {
            queue.push_back(dep);
        }
    }
    drop(queue);
    drop(indegree);
    let mut remaining = shared.remaining.lock().unwrap();
    *remaining -= 1;
    shared.cv.notify_all();
}

/// Run a node's command with all declared outputs redirected to temp files;
/// rename them into place only after the command succeeds.
fn run_node(node: &graph::Node, root: &Path, verbose: bool) -> Result<()> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if let Some(output) = &node.output {
        pairs.push(tmp_pair(output));
    }
    if let Some(dep_file) = &node.dep_file {
        pairs.push(tmp_pair(dep_file));
    }

    let mut args = node.args.clone();
    for (final_path, tmp) in &pairs {
        for arg in args.iter_mut() {
            if arg == final_path {
                *arg = tmp.clone();
            }
        }
        let _ = std::fs::remove_file(root.join(tmp));
    }

    let job = Job {
        program: node.program.clone(),
        args,
        label: node.label.clone(),
        cwd: node.cwd.clone().unwrap_or_else(|| root.to_owned()),
    };
    executor::run_job(&job, verbose)?;

    for (final_path, tmp) in &pairs {
        std::fs::rename(root.join(tmp), root.join(final_path)).map_err(|err| {
            anyhow::anyhow!(
                "failed to install `{}` from `{}`: {err}",
                root.join(final_path).display(),
                root.join(tmp).display()
            )
        })?;
    }
    Ok(())
}

fn tmp_pair(final_path: &Path) -> (String, String) {
    let final_str = final_path.display().to_string();
    let tmp = format!("{final_str}{TMP_SUFFIX}");
    (final_str, tmp)
}
