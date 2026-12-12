//! Target template resolution at the TOML value level.
//!
//! Templates are resolved **before** deserialization into the typed model:
//! merging raw `toml::Value` tables avoids the "was this field explicitly
//! set?" problem entirely. A template table is copied into a target table
//! for every key the target does not set itself; arrays concatenate
//! (template first), tables merge recursively.

use anyhow::{Result, bail};
use toml::Value;

/// Resolve `[templates.X]` inheritance for the `target` table of a raw
/// manifest value. Mutates `root` in place: templates are consumed and the
/// `templates` key removed.
pub fn resolve_templates(root: &mut Value) -> Result<()> {
    let Some(templates) = root.get("templates").cloned() else {
        return Ok(());
    };
    let Some(template_table) = templates.as_table() else {
        bail!("[templates] must be a table");
    };

    // Remove templates from the tree before merging (Config rejects unknown keys).
    if let Some(table) = root.as_table_mut() {
        table.remove("templates");
    }

    let Some(targets) = root.get_mut("target").and_then(|t| t.as_table_mut()) else {
        return Ok(()); // no targets: nothing to inherit
    };

    for (name, target) in targets.iter_mut() {
        let template_refs: Vec<String> = match target.get("template") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            Some(_) => bail!("target `{name}`: `template` must be a string or array of strings"),
            None => continue,
        };

        // Drop the reference before merging (not part of the final schema).
        if let Some(table) = target.as_table_mut() {
            table.remove("template");
        }

        // Resolve chains with cycle detection per target.
        let mut merged = Value::Table(toml::map::Map::new());
        let mut chain: Vec<String> = Vec::new();
        for tref in &template_refs {
            resolve_template_ref(template_table, tref, &mut merged, &mut chain, name)?;
        }

        if let Some(target_table) = target.as_table_mut() {
            merge_into_target(target_table, &merged);
        }
    }
    Ok(())
}

/// Merge one template (recursively resolving its own `template` reference)
/// into `acc`.
fn resolve_template_ref(
    templates: &toml::map::Map<String, Value>,
    name: &str,
    acc: &mut Value,
    chain: &mut Vec<String>,
    for_target: &str,
) -> Result<()> {
    if chain.contains(&name.to_string()) {
        bail!(
            "target `{for_target}`: template inheritance cycle: {} -> {name}",
            chain.join(" -> ")
        );
    }
    let Some(template) = templates.get(name) else {
        bail!("target `{for_target}`: unknown template `{name}`");
    };
    chain.push(name.to_string());

    // Template itself may inherit from another template.
    if let Some(parent_name) = template.get("template").and_then(|v| v.as_str()) {
        resolve_template_ref(templates, parent_name, acc, chain, for_target)?;
    }

    if let (Some(template_table), Some(acc_table)) =
        (template.as_table(), acc.as_table_mut())
    {
        for (k, v) in template_table {
            if k == "template" {
                continue;
            }
            merge_value(acc_table, k, v);
        }
    }
    chain.pop();
    Ok(())
}

/// Merge template key `k` (value `v`) into `target_table`: missing keys are
/// added; arrays concatenate (template first); tables merge recursively;
/// scalars keep the target's value.
fn merge_value(target_table: &mut toml::map::Map<String, Value>, k: &str, v: &Value) {
    match target_table.get_mut(k) {
        None => {
            target_table.insert(k.to_string(), v.clone());
        }
        Some(Value::Array(existing)) => {
            if let Value::Array(tpl) = v {
                let mut combined = tpl.clone();
                combined.extend(existing.iter().cloned());
                target_table.insert(k.to_string(), Value::Array(combined));
            }
        }
        Some(Value::Table(existing)) => {
            if let Value::Table(tpl) = v {
                for (kk, vv) in tpl {
                    if !existing.contains_key(kk) {
                        existing.insert(kk.clone(), vv.clone());
                    }
                }
            }
        }
        _ => {} // target's scalar wins
    }
}

/// Merge resolved template values into a target table (target keys win for
/// scalars; arrays concatenate template-first).
fn merge_into_target(target_table: &mut toml::map::Map<String, Value>, merged: &Value) {
    if let Value::Table(merged_table) = merged {
        for (k, v) in merged_table {
            match target_table.get_mut(k) {
                None => {
                    target_table.insert(k.clone(), v.clone());
                }
                Some(Value::Array(existing)) => {
                    if let Value::Array(tpl) = v {
                        let mut combined = tpl.clone();
                        combined.extend(existing.iter().cloned());
                        target_table.insert(k.to_string(), Value::Array(combined));
                    }
                }
                _ => {} // target's value wins
            }
        }
    }
}
