//! Persistent per-node build state (fingerprints) backed by redb.
use std::path::Path;

use anyhow::{Context, Result};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

const TABLE: TableDefinition<'static, &'static str, &'static [u8]> =
    TableDefinition::new("fingerprints");

/// Per-node build state, persisted in `build/<profile>/.cbuild/state`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// Content hash of everything this node's output depends on.
    pub input_hash: String,
    /// Header files discovered by the compiler for compile nodes.
    pub dep_files: Vec<String>,
}

pub struct State {
    db: Database,
}

impl State {
    pub fn open(path: &Path) -> Result<State> {
        let db = Database::create(path)
            .with_context(|| format!("failed to open state database {}", path.display()))?;
        Ok(State { db })
    }

    pub fn get(&self, key: &str) -> Result<Option<Entry>> {
        let txn = self.db.begin_read()?;
        let Ok(table) = txn.open_table(TABLE) else {
            return Ok(None);
        };
        let Some(data) = table.get(key)? else {
            return Ok(None);
        };
        let entry =
            serde_json::from_slice(data.value()).context("corrupt entry in state database")?;
        Ok(Some(entry))
    }

    pub fn put(&self, key: &str, entry: &Entry) -> Result<()> {
        let bytes = serde_json::to_vec(entry).context("failed to serialize state entry")?;
        let txn = self.db.begin_write()?;
        {
            let mut table = txn.open_table(TABLE)?;
            table.insert(key, bytes.as_slice())?;
        }
        txn.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("state")).unwrap();

        assert_eq!(state.get("k").unwrap(), None);

        let entry = Entry {
            input_hash: "abc123".to_owned(),
            dep_files: vec!["include/foo.h".to_owned()],
        };
        state.put("k", &entry).unwrap();
        assert_eq!(state.get("k").unwrap(), Some(entry));
        drop(state);

        // reopen: persistence
        let state = State::open(&dir.path().join("state")).unwrap();
        assert!(state.get("k").unwrap().is_some());
    }
}
