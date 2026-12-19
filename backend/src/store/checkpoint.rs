//! Checkpoints are disposable. Hash the exact JSON before appending the
//! checksum, so loading a streamed projection need not rebuild a JSON tree.
use super::{images, Connection, Snapshot};
use crate::snapshot_view::Checkpoint;
use git2::{ObjectType, Oid};

pub(super) fn encode(state: &Snapshot) -> Option<(String, images::Blobs)> {
    // History and transcripts live in their own tables. Only the attachment
    // slots on nodes require a mutable JSON tree, even for a long conversation.
    let has_images = state.nodes.values().any(|node| {
        node.instruction_images.is_some()
            || node
                .pending_messages
                .iter()
                .chain(&node.feedback_claims)
                .any(|message| message.images.is_some())
            || node
                .feedback_continuation
                .as_ref()
                .is_some_and(|c| c.images.is_some())
    });
    let (mut payload, blobs) = if has_images {
        let mut nodes = serde_json::json!({"nodes": state.nodes});
        let blobs = images::Blobs::extract(&mut nodes).ok()?;
        let view = Checkpoint {
            state,
            nodes: &nodes["nodes"],
        };
        (serde_json::to_string(&view).ok()?, blobs)
    } else {
        let view = Checkpoint {
            state,
            nodes: &state.nodes,
        };
        (serde_json::to_string(&view).ok()?, images::Blobs::default())
    };
    let checksum = Oid::hash_object(ObjectType::Blob, payload.as_bytes()).ok()?;
    if payload.pop()? != '}' {
        return None;
    }
    payload.push_str(&format!(",\"checksum\":\"{checksum}\"}}"));
    Some((payload, blobs))
}

pub(super) fn decode(mut payload: String, source: Option<(&Connection, &str)>) -> Option<Snapshot> {
    // Early DAG projections lack turn intent, user claims and feedback origins.
    // Replay their events once. Historical batch and Direct checkpoints stay valid.
    let compatible = |state: Snapshot, version: u64| {
        (version == 2 || !state.planner_workspaces()).then_some(state)
    };
    // Streamed writers append the checksum last. Older tools may instead have
    // inserted it into a sorted JSON map; keep their canonical verification.
    let tail = payload
        .strip_suffix("\"}")
        .and_then(|s| s.rsplit_once(",\"checksum\":\""))
        .filter(|(_, checksum)| checksum.len() == 40);
    let mut value = if let Some((prefix, checksum)) = tail {
        let len = prefix.len();
        let expected = Oid::from_str(checksum).ok()?;
        payload.truncate(len);
        payload.push('}');
        if Oid::hash_object(ObjectType::Blob, payload.as_bytes()).ok()? != expected {
            return None;
        }
        if !payload.contains(images::REF) {
            if payload.starts_with("{\"formatVersion\":2,") {
                return serde_json::from_str(&payload).ok();
            }
            if payload.starts_with("{\"formatVersion\":1,") {
                return compatible(serde_json::from_str(&payload).ok()?, 1);
            }
        }
        serde_json::from_str::<serde_json::Value>(&payload).ok()?
    } else {
        let mut value = serde_json::from_str::<serde_json::Value>(&payload).ok()?;
        let checksum = value.as_object_mut()?.remove("checksum")?;
        let bytes = serde_json::to_vec(&value).ok()?;
        let expected = Oid::hash_object(ObjectType::Blob, &bytes).ok()?;
        if checksum.as_str()? != expected.to_string() {
            return None;
        }
        value
    };
    let version = value["formatVersion"].as_u64()?;
    if !matches!(version, 1 | 2) {
        return None;
    }
    images::restore(&mut value, source).ok()?;
    compatible(serde_json::from_value(value).ok()?, version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_dag_checkpoints_require_replay_but_batch_checkpoints_still_load() {
        let mut state = Snapshot::default();
        state.graph.nodes.push(crate::model::Node {
            id: "task".into(),
            task: "task".into(),
            isolated_workspace: None,
        });
        let (batch, _) = encode(&state).unwrap();
        assert!(decode(batch, None).is_some());
        state.graph.nodes[0].isolated_workspace = Some(false);
        let (dag, _) = encode(&state).unwrap();
        assert!(decode(dag.clone(), None).is_some());

        let (prefix, _) = dag.rsplit_once(",\"checksum\":").unwrap();
        let mut old = prefix.replacen("\"formatVersion\":2", "\"formatVersion\":1", 1);
        old.push('}');
        let checksum = Oid::hash_object(ObjectType::Blob, old.as_bytes()).unwrap();
        old.pop();
        old.push_str(&format!(",\"checksum\":\"{checksum}\"}}"));
        assert!(decode(old, None).is_none());
    }

    #[test]
    fn streamed_checkpoint_and_legacy_sorted_checksum_both_require_valid_bytes() {
        let state = Snapshot {
            run_id: "streamed".into(),
            title: Some("formatVersion, 中文".into()),
            ..Default::default()
        };
        let (streamed, _) = encode(&state).unwrap();
        let mut legacy = crate::snapshot_view::checkpoint_projection(&state);
        let canonical = serde_json::to_string(&legacy).unwrap();
        let digest = Oid::hash_object(ObjectType::Blob, canonical.as_bytes()).unwrap();
        let mut appended = canonical;
        appended.pop();
        appended.push_str(&format!(",\"checksum\":\"{digest}\"}}"));
        legacy["checksum"] = serde_json::json!(digest.to_string());
        for payload in [streamed, appended, legacy.to_string()] {
            let restored = decode(payload.clone(), None).unwrap();
            assert_eq!(restored.run_id, state.run_id);
            assert_eq!(restored.title, state.title);
            assert!(decode(payload.replace("streamed", "broken"), None).is_none());
        }
    }
}
