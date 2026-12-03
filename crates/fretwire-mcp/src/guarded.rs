use crate::server::Fretwire;
use fretwire_core::backup::Backup;
use fretwire_mcp::{
    device::UsbDevice,
    install::{self, Plan, Source},
};
use rmcp::{
    RoleServer, handler::server::wrapper::Parameters, service::RequestContext, tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::Read,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

type R = Result<String, String>;
#[derive(Clone, Default)]
pub struct Plans {
    pub lifecycle: Arc<tokio::sync::Mutex<()>>,
    pub pending: Arc<Mutex<HashMap<String, Plan>>>,
    pub generation: Arc<AtomicU64>,
}
impl Plans {
    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.pending.lock().unwrap().clear();
    }
}
#[derive(Deserialize, JsonSchema)]
pub struct EmptyArgs {
    pub setlist: i64,
    pub bank_count: usize,
    #[serde(default = "first")]
    pub start_bank: i64,
}
fn first() -> i64 {
    1
}
#[derive(Deserialize, JsonSchema)]
pub struct PlanArgs {
    /// Local preset-only Fretwire export. Use a hardware-read export, not unverified generated blobs.
    pub source_path: String,
    pub source_setlist: i64,
    pub source_indices: Vec<i64>,
    pub target_setlist: i64,
    /// Display bank number 1..32, not a zero-based preset index.
    pub target_start_bank: i64,
}
#[derive(Deserialize, JsonSchema)]
pub struct ApplyArgs {
    pub plan_id: String,
    pub confirm: bool,
}

#[tool_router(router = guard_read_tools, vis = "pub")]
impl Fretwire {
    /// Find one to four consecutive unused four-preset banks.
    /// Saved documents are preserved, even if named New Preset. Does not navigate or write.
    #[tool(annotations(read_only_hint = true))]
    async fn find_empty_banks(&self, Parameters(a): Parameters<EmptyArgs>) -> R {
        let _lifecycle = self.plans.lifecycle.lock().await;
        let state = self.session();
        tokio::task::spawn_blocking(move || {
            let mut lock = state.lock().map_err(|_| "Session lock poisoned")?;
            let session = lock.as_mut().ok_or("Call device_connect first")?;
            let banks = install::find_empty_banks(
                &mut UsbDevice(session),
                a.setlist,
                a.bank_count,
                a.start_bank,
            )?;
            Ok(serde_json::json!({
                "setlist": a.setlist,
                "display_banks": banks,
                "empty_evidence": "no saved document in any slot",
                "written": false
            })
            .to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }
    /// Prepare a single-use, ten-minute install plan from complete groups of four.
    /// Requires a valid hardware export and unchanged saved current preset.
    /// Plans never authorise writes by themselves; present placements for user review.
    #[tool(annotations(read_only_hint = true))]
    async fn plan_preset_install(&self, Parameters(a): Parameters<PlanArgs>) -> R {
        let _lifecycle = self.plans.lifecycle.lock().await;
        let state = self.session();
        let plans = self.plans.clone();
        tokio::task::spawn_blocking(move || {
            if !(1..=32).contains(&a.target_start_bank) {
                return Err("Target display bank must be 1..32".into());
            }
            let sources = read_install_sources(&a)?;
            let mut lock = state.lock().map_err(|_| "Session lock poisoned")?;
            let session = lock.as_mut().ok_or("Call device_connect first")?;
            let generation = plans.generation.load(Ordering::SeqCst);
            let id = new_plan_id()?;
            let plan = install::plan(
                &mut UsbDevice(session),
                id.clone(),
                generation,
                a.target_setlist,
                (a.target_start_bank - 1) * 4,
                sources,
            )?;
            let result = serde_json::json!({
                "plan_id": id,
                "expires_in_seconds": 600,
                "placements": plan.placements(),
                "original": plan.original,
                "written": false,
                "overwrite_policy": "reject every saved destination document"
            });
            let mut pending = plans.pending.lock().map_err(|_| "Plan lock poisoned")?;
            pending.retain(|_, plan| plan.created.elapsed().as_secs() < 600);
            if pending.len() >= 32 {
                return Err("Too many pending plans; disconnect to clear".into());
            }
            pending.insert(id, plan);
            Ok(result.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

#[tool_router(router = guard_write_tools, vis = "pub")]
impl Fretwire {
    /// Persist a user-authorised plan into empty slots.
    /// Rechecks emptiness and edit state, verifies before save and after flash readback.
    /// Stops on the first mismatch or cancellation; an in-flight save is read back first.
    /// Requires --allow-install and confirm=true. No rollback or automatic retry.
    #[tool(annotations(read_only_hint = false, destructive_hint = true))]
    async fn install_presets_verified(
        &self,
        Parameters(a): Parameters<ApplyArgs>,
        context: RequestContext<RoleServer>,
    ) -> R {
        if !self.gates.install || !a.confirm {
            return Err("Requires --allow-install, user authorisation and confirm=true".into());
        }
        let lifecycle = self.plans.lifecycle.clone().lock_owned().await;
        let cancellation = context.ct.clone();
        let input_closed = Arc::clone(&self.input_closed);
        let state = self.session();
        let plans = self.plans.clone();
        let audit = self.audit_root.clone();
        tokio::task::spawn_blocking(move || {
            let _lifecycle = lifecycle;
            let mut lock = state.lock().map_err(|_| "Session lock poisoned")?;
            let session = lock
                .as_mut()
                .ok_or("Session disconnected; make a new plan")?;
            let plan = plans
                .pending
                .lock()
                .map_err(|_| "Plan lock poisoned")?
                .remove(&a.plan_id)
                .ok_or("Unknown, consumed or invalidated plan")?;
            let audit =
                audit.ok_or("Set XDG_STATE_HOME or HOME to enable installation audit files")?;
            let report = install::install(
                &mut UsbDevice(session),
                plan,
                plans.generation.load(Ordering::SeqCst),
                &audit,
                || cancellation.is_cancelled() || input_closed.load(Ordering::SeqCst),
            )?;
            serde_json::to_string(&report).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

fn read_install_sources(args: &PlanArgs) -> Result<Vec<Source>, String> {
    if !(0..8).contains(&args.source_setlist)
        || args
            .source_indices
            .iter()
            .any(|index| !(0..128).contains(index))
    {
        return Err("Source setlist must be 0–7 and source preset indices must be 0–127".into());
    }
    if args.source_indices.is_empty()
        || args.source_indices.len() > 16
        || !args.source_indices.len().is_multiple_of(4)
    {
        return Err("Select one to four complete groups of four source presets".into());
    }

    const MAX_EXPORT_BYTES: u64 = 20 * 1024 * 1024;
    let metadata = std::fs::metadata(&args.source_path).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("Source must be a regular export file".into());
    }
    if metadata.len() > MAX_EXPORT_BYTES {
        return Err("Export exceeds 20 MiB limit".into());
    }

    let file = std::fs::File::open(&args.source_path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_EXPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_EXPORT_BYTES {
        return Err("Export exceeds 20 MiB limit".into());
    }

    let json = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
    let backup = Backup::from_json(json).map_err(|e| e.to_string())?;
    if !backup.is_presets_only() {
        return Err("Source export must contain presets only".into());
    }
    if backup.device != "Helix Floor" {
        return Err("Source export must identify Helix Floor".into());
    }

    let mut seen = std::collections::HashSet::new();
    args.source_indices
        .iter()
        .map(|index| {
            if !seen.insert(*index) {
                return Err("Duplicate source index".to_string());
            }
            let preset = backup
                .preset(args.source_setlist, *index)
                .ok_or(format!("Missing source preset {index}"))?;
            Ok(Source {
                name: preset.name.clone(),
                raw: preset.raw.clone(),
            })
        })
        .collect()
}

fn new_plan_id() -> Result<String, String> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    Ok(format!("plan-{}-{timestamp}", std::process::id()))
}

pub fn default_audit_root() -> Option<PathBuf> {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .map(|state| state.join("fretwire/mcp-runs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_out_of_range_source_addresses_before_reading_the_export() {
        for (source_setlist, first_index) in [(-1, 0), (8, 0), (0, -1), (0, 128)] {
            let args = PlanArgs {
                source_path: "missing-source-export.json".into(),
                source_setlist,
                source_indices: vec![first_index, 1, 2, 3],
                target_setlist: 0,
                target_start_bank: 1,
            };
            let Err(error) = read_install_sources(&args) else {
                panic!("out-of-range source address was accepted");
            };
            assert_eq!(
                error,
                "Source setlist must be 0–7 and source preset indices must be 0–127"
            );
        }
    }
}
