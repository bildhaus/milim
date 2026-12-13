//! Workspace snapshots at both boundaries of a turn.

use crate::keyed_lock::KeyedLockLease;
use milim_control_contract::FrozenRunConfigV1;
use serde_json::json;

use super::RunManager;

impl RunManager {
    /// Checkpoint the thread's Git workspace before a run that may change
    /// files, whichever client started it, and record the outcome on the
    /// run's timeline as a `workspace_checkpoint` item.
    pub(super) async fn checkpoint_turn_workspace(
        &self,
        thread_id: &str,
        run_id: &str,
        config: &FrozenRunConfigV1,
    ) {
        let Some(folder) = turn_checkpoint_folder(config) else {
            return;
        };
        // A new run must not start writing while the previous run is still
        // taking its final snapshot. Only the two boundaries hold this lock.
        let lease = KeyedLockLease::acquire(&self.checkpoint_locks, &folder.to_string_lossy());
        let _guard = lease.lock().await;
        let label = run_id.to_string();
        let outcome = tokio::task::spawn_blocking(move || {
            crate::routes::turn_workspace_checkpoint(&folder, &label)
        })
        .await;
        let data = match outcome {
            Ok(Ok(mut checkpoint)) => {
                let mut active = self
                    .turn_checkpoints
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // Concurrent writers to one checkout cannot be attributed to
                // either chat. Keep the restore points but disable turn undo.
                for other in active
                    .values_mut()
                    .filter(|other| other.root == checkpoint.root)
                {
                    other.overlap = true;
                    checkpoint.overlap = true;
                }
                active.insert(run_id.to_string(), checkpoint.clone());
                json!({ "status": "created", "checkpoint": checkpoint })
            }
            Ok(Err(skip)) => json!({
                "status": "skipped",
                "reason": if skip.not_git { "not_git" } else { "error" },
                "message": skip.message,
            }),
            Err(error) => json!({
                "status": "skipped",
                "reason": "error",
                "message": format!("Workspace checkpoint failed: {error}"),
            }),
        };
        let _ = self.persist_and_emit(thread_id, Some(run_id), "workspace_checkpoint", data);
    }

    pub(super) async fn complete_turn_workspace(&self, run_id: &str) {
        let active = || {
            self.turn_checkpoints
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let Some(folder) = active().get(run_id).map(|item| item.folder.clone()) else {
            return;
        };
        let lease = KeyedLockLease::acquire(&self.checkpoint_locks, &folder);
        let _guard = lease.lock().await;
        let Some(checkpoint) = active().remove(run_id) else {
            return;
        };
        if checkpoint.overlap {
            return;
        }
        let root = std::path::PathBuf::from(checkpoint.root);
        let start = checkpoint.reference;
        match tokio::task::spawn_blocking(move || {
            crate::routes::complete_turn_checkpoint(&root, Some(start))
        })
        .await
        {
            Ok(result) if result.ok => {}
            Ok(result) => tracing::warn!(run_id, "Turn snapshot unavailable: {}", result.message),
            Err(error) => tracing::warn!(run_id, "Turn snapshot failed: {error}"),
        }
    }
}

/// The folder to checkpoint before a run, or `None` when the run cannot
/// change files: Plan mode, no folder, or a provider turn without tools.
pub(super) fn turn_checkpoint_folder(config: &FrozenRunConfigV1) -> Option<std::path::PathBuf> {
    if config.plan_mode {
        return None;
    }
    let tool_mode = config
        .agent
        .as_ref()
        .map_or(config.tool_mode.as_str(), |agent| agent.tool_mode.as_str());
    let may_change_files = match config.adapter.as_str() {
        "codex" | "claude" | "opencode" | "pi" => true,
        "provider" => tool_mode != "none",
        _ => false,
    };
    let folder = config.workspace.as_deref().map(str::trim)?;
    (may_change_files && !folder.is_empty()).then(|| std::path::PathBuf::from(folder))
}
