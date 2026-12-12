//! Live output never changes the event prefix. Late output for a settled
//! attempt can change recovery evidence, so it needs the general projection.
use super::{execution_metadata_with_status, Execution, Snapshot, Value};
use crate::api_contract::SnapshotDelta;
use std::{collections::BTreeMap, sync::Arc};

/// Last advertised projection. Keep the large immutable history shared, even
/// when a concurrent reader is still serializing the original full snapshot.
#[derive(Clone)]
pub(crate) struct BrowserBase {
    pub(crate) metadata: Arc<Value>,
    output: BTreeMap<String, Value>,
}

impl BrowserBase {
    pub(crate) fn new(metadata: Arc<Value>) -> Self {
        Self { metadata, output: BTreeMap::new() }
    }

    pub(crate) fn advance(&mut self, delta: &SnapshotDelta) {
        // Output patches only replace existing fields, never add/remove keys.
        // Retain the latest value of each field, not a chain of deltas.
        for (key, value) in &delta.set {
            debug_assert!(self.metadata.get(key).is_some());
            self.output.insert(key.clone(), value.clone());
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.output.get(key).or_else(|| self.metadata.get(key))
    }
}

pub(crate) struct OutputCursor {
    version: String,
    run: String,
    after: i64,
    executions: Vec<String>,
    mergers: Vec<String>,
    dirty: [bool; 2],
    metrics: bool,
}

impl OutputCursor {
    pub(crate) fn new(version: String, metadata: &Value) -> Option<Self> {
        let statuses = |key: &str| -> Option<Vec<String>> {
            metadata[key]
                .as_array()?
                .iter()
                .map(|e| e["status"].as_str().map(str::to_owned))
                .collect()
        };
        Some(Self {
            version,
            run: metadata["runId"].as_str()?.to_owned(),
            after: metadata["events"]
                .as_array()?
                .last()
                .map_or(Some(0), |e| e["sequence"].as_i64())?,
            executions: statuses("executions")?,
            mergers: statuses("mergers")?,
            dirty: [false; 2],
            metrics: false,
        })
    }

    pub(crate) fn record(
        &mut self,
        state: &Snapshot,
        outputs: &[(String, usize, bool)],
        metrics: bool,
    ) -> bool {
        for (id, _, _) in outputs {
            // Match Store::apply_output's lookup order. Do not keep a partial
            // fast patch if any member of the batch needs full recovery hints.
            let Some((index, execution)) = state.executions.iter().map(|e| (0, e))
                .chain(state.mergers.iter().map(|e| (1, e)))
                .find(|(_, e)| e.id == *id)
            else { return false };
            if execution.status != "running" {
                return false;
            }
            self.dirty[index] = true;
        }
        self.metrics |= metrics;
        true
    }

    pub(crate) fn delta(
        &mut self,
        state: &Snapshot,
        requested: &str,
        version: &str,
    ) -> Result<Option<SnapshotDelta>, String> {
        if self.version != requested
            || self.run != state.run_id
            || !self.dirty.contains(&true)
            || self.executions.len() != state.executions.len()
            || self.mergers.len() != state.mergers.len()
        {
            return Ok(None);
        }
        let rows = |items: &[Execution], statuses: &[String]| {
            serde_json::to_value(
                items
                    .iter()
                    .zip(statuses)
                    .map(|(e, status)| execution_metadata_with_status(e, status))
                    .collect::<Vec<_>>(),
            )
            .map_err(|e| e.to_string())
        };
        let mut set = std::collections::BTreeMap::new();
        if self.dirty[0] {
            set.insert(
                "executions".into(),
                rows(&state.executions, &self.executions)?,
            );
        }
        if self.dirty[1] {
            set.insert("mergers".into(), rows(&state.mergers, &self.mergers)?);
        }
        if self.metrics {
            set.insert(
                "runMetrics".into(),
                serde_json::to_value(&state.run_metrics).map_err(|e| e.to_string())?,
            );
        }
        self.dirty = [false; 2];
        self.metrics = false;
        self.version = version.to_owned();
        Ok(Some(SnapshotDelta {
            base_version: requested.into(),
            version: version.into(),
            after_sequence: self.after,
            events: Vec::new(),
            removed: Vec::new(),
            set,
        }))
    }
}
