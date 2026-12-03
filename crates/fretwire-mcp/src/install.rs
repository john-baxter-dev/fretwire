use crate::document::{self, Result};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Identity {
    pub setlist: i64,
    pub slot: i64,
    pub name: String,
    pub snapshot: Option<i64>,
}

pub trait Device {
    fn check_floor(&self) -> Result<()>;
    fn read_slot(&mut self, setlist: i64, slot: i64) -> Result<Option<Vec<u8>>>;
    fn current(&mut self) -> Result<(Identity, Vec<u8>)>;
    fn stage(
        &mut self,
        setlist: i64,
        slot: i64,
        raw: &[u8],
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>>;
    fn save(
        &mut self,
        setlist: i64,
        slot: i64,
        name: &str,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<()>;
    fn names(&mut self, setlist: i64) -> Result<Vec<(i64, String)>>;
    fn select(&mut self, id: &Identity, is_cancelled: &dyn Fn() -> bool) -> Result<()>;
}

#[derive(Clone)]
pub struct Source {
    pub name: String,
    pub raw: Vec<u8>,
}
#[derive(Clone)]
pub struct Plan {
    pub id: String,
    pub generation: u64,
    pub created: Instant,
    pub setlist: i64,
    pub start_slot: i64,
    pub sources: Vec<Source>,
    pub original: Identity,
    pub original_raw: Vec<u8>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Placement {
    pub name: String,
    pub setlist: i64,
    pub slot: i64,
    pub display: String,
    pub sha256: String,
}
impl Plan {
    pub fn placements(&self) -> Vec<Placement> {
        self.sources
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let slot = self.start_slot + i as i64;
                Placement {
                    name: s.name.clone(),
                    setlist: self.setlist,
                    slot,
                    display: format!("{:02}{}", slot / 4 + 1, (b'A' + (slot % 4) as u8) as char),
                    sha256: document::digest(&s.raw),
                }
            })
            .collect()
    }
}

fn address(setlist: i64, start: i64, count: usize) -> Result<()> {
    if !(0..8).contains(&setlist)
        || !(0..128).contains(&start)
        || start % 4 != 0
        || count == 0
        || !count.is_multiple_of(4)
        || count > 16
        || start + count as i64 > 128
    {
        return Err("Use setlist 0..7 and one to four complete aligned four-preset banks within slots 0..127".into());
    }
    Ok(())
}

pub fn find_empty_banks(
    d: &mut impl Device,
    setlist: i64,
    count: usize,
    start_bank: i64,
) -> Result<Vec<i64>> {
    if !(1..=32).contains(&start_bank) || !(1..=4).contains(&count) {
        return Err("Use display bank 1..32 and count 1..4".into());
    }
    address(setlist, (start_bank - 1) * 4, count * 4)?;
    d.check_floor()?;
    let mut run = Vec::new();
    for bank in start_bank..=32 {
        let mut empty = true;
        for slot in (bank - 1) * 4..bank * 4 {
            if d.read_slot(setlist, slot)?.is_some() {
                empty = false;
                break;
            }
        }
        if empty {
            run.push(bank);
        } else {
            run.clear();
        }
        if run.len() == count {
            return Ok(run);
        }
    }
    Err("No sufficient consecutive banks with absent stored documents; named or saved blank presets are preserved".into())
}

pub fn plan(
    d: &mut impl Device,
    id: String,
    generation: u64,
    setlist: i64,
    start_slot: i64,
    sources: Vec<Source>,
) -> Result<Plan> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("Invalid plan ID".into());
    }
    address(setlist, start_slot, sources.len())?;
    d.check_floor()?;
    let mut names = HashSet::new();
    for s in &sources {
        if s.name.is_empty()
            || s.name.len() > 15
            || !s.name.bytes().all(|b| (32..127).contains(&b))
            || !names.insert(s.name.clone())
        {
            return Err("Preset names must be unique, printable ASCII, 1–15 characters".into());
        }
        document::validate_source(&s.raw)?;
    }
    let (original, original_raw) = d.current()?;
    if !matches!(original.snapshot, Some(0..=7)) {
        return Err("Current Floor snapshot is unavailable or out of range".into());
    }
    let saved = d
        .read_slot(original.setlist, original.slot)?
        .ok_or("Current preset has no saved document; select a saved preset before planning")?;
    if !d
        .names(original.setlist)?
        .iter()
        .any(|(slot, name)| *slot == original.slot && name == &original.name)
    {
        return Err("Current preset name differs from its saved slot".into());
    }
    document::equivalent(&original_raw, &saved)
        .map_err(|e| format!("Current buffer may have unsaved edits: {e}"))?;
    for offset in 0..sources.len() {
        if d.read_slot(setlist, start_slot + offset as i64)?.is_some() {
            return Err(format!(
                "Destination {} now contains a saved document",
                start_slot + offset as i64
            ));
        }
    }
    Ok(Plan {
        id,
        generation,
        created: Instant::now(),
        setlist,
        start_slot,
        sources,
        original,
        original_raw,
    })
}

#[derive(Debug, Serialize)]
pub struct InstallReport {
    pub plan_id: String,
    pub completed: Vec<Placement>,
    pub failed_slot: Option<i64>,
    pub error: Option<String>,
    pub original_restored: bool,
    pub audit_dir: PathBuf,
    pub audit_durability: &'static str,
}

fn event(log: &mut fs::File, data: serde_json::Value) -> Result<()> {
    serde_json::to_writer(&mut *log, &data).map_err(|e| e.to_string())?;
    log.write_all(b"\n")
        .and_then(|_| log.sync_all())
        .map_err(|e| e.to_string())
}

pub fn install(
    d: &mut impl Device,
    p: Plan,
    generation: u64,
    root: &Path,
    is_cancelled: impl Fn() -> bool,
) -> Result<InstallReport> {
    if p.generation != generation || p.created.elapsed() > Duration::from_secs(600) {
        return Err("Plan expired or session changed; create a new plan".into());
    }
    address(p.setlist, p.start_slot, p.sources.len())?;
    if p.id.is_empty() || !p.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("Invalid plan ID".into());
    }
    for source in &p.sources {
        document::validate_source(&source.raw)?;
    }
    d.check_floor()?;
    let (current, raw) = d.current()?;
    if current != p.original {
        return Err("Current preset identity changed since planning".into());
    }
    document::equivalent(&raw, &p.original_raw)
        .map_err(|e| format!("Current edit buffer changed since planning: {e}"))?;
    let saved = d
        .read_slot(current.setlist, current.slot)?
        .ok_or("Original saved preset disappeared")?;
    document::equivalent(&raw, &saved)?;
    for offset in 0..p.sources.len() {
        if d.read_slot(p.setlist, p.start_slot + offset as i64)?
            .is_some()
        {
            return Err("Destination became occupied; nothing was written".into());
        }
    }
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let audit = root.join(&p.id);
    create_private_audit_dir(&audit)?;
    write_synced(&audit.join("original-edit-buffer.bin"), &raw)?;
    write_synced(&audit.join("original-saved.bin"), &saved)?;
    let mut log = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(audit.join("events.jsonl"))
        .map_err(|e| e.to_string())?;
    let mut report = InstallReport {
        plan_id: p.id.clone(),
        completed: vec![],
        failed_slot: None,
        error: None,
        original_restored: false,
        audit_dir: audit.clone(),
        audit_durability: "best-effort local audit; host power-loss durability is not guaranteed",
    };
    event(
        &mut log,
        serde_json::json!({
            "event": "started",
            "original": p.original,
            "placements": p.placements()
        }),
    )?;
    for (source, placement) in p.sources.iter().zip(p.placements()) {
        if is_cancelled() {
            report.error =
                Some("Installation cancelled; remaining presets were not written".into());
            break;
        }
        let outcome = (|| -> Result<()> {
            if d.read_slot(p.setlist, placement.slot)?.is_some() {
                return Err("Destination changed immediately before write".into());
            }
            event(
                &mut log,
                serde_json::json!({"event":"empty_confirmed","target":placement}),
            )?;
            if placement.slot == p.start_slot {
                verify_original_state(d, &p)?;
            }
            if is_cancelled() {
                return Err("Installation cancelled before staging".into());
            }
            let buffer = d.stage(p.setlist, placement.slot, &source.raw, &is_cancelled)?;
            document::equivalent(&source.raw, &buffer)?;
            event(
                &mut log,
                serde_json::json!({"event":"buffer_verified","slot":placement.slot}),
            )?;
            if d.read_slot(p.setlist, placement.slot)?.is_some() {
                return Err("Destination became occupied before save".into());
            }
            let (staged_identity, staged_buffer) = d.current()?;
            if staged_identity.setlist != p.setlist || staged_identity.slot != placement.slot {
                return Err("Device selection changed before save".into());
            }
            document::equivalent(&source.raw, &staged_buffer)?;
            if is_cancelled() {
                return Err("Installation cancelled before save".into());
            }
            d.save(p.setlist, placement.slot, &source.name, &is_cancelled)?;
            let flash = d
                .read_slot(p.setlist, placement.slot)?
                .ok_or("Save returned but no document exists")?;
            write_synced(&audit.join(format!("slot-{}.bin", placement.slot)), &flash)?;
            document::equivalent(&source.raw, &flash)?;
            if !d
                .names(p.setlist)?
                .iter()
                .any(|(i, n)| *i == placement.slot && n == &source.name)
            {
                return Err("Saved name does not match".into());
            }
            Ok(())
        })();
        if let Err(e) = outcome {
            report.failed_slot = Some(placement.slot);
            report.error = Some(e);
            break;
        }
        report.completed.push(placement.clone());
        if let Err(error) = event(
            &mut log,
            serde_json::json!({"event":"flash_verified","target":placement}),
        ) {
            report.error = Some(format!("Preset verified but audit event failed: {error}"));
            break;
        }
        if is_cancelled() {
            report.error =
                Some("Installation cancelled; remaining presets were not written".into());
            break;
        }
    }
    // Never hide a failed write by navigating away from its diagnostic edit buffer.
    if report.error.is_none() {
        match d.select(&p.original, &is_cancelled) {
            Ok(()) => report.original_restored = true,
            Err(e) => {
                report.error = Some(format!(
                    "Presets verified, but original selection could not be restored: {e}"
                ))
            }
        }
    }
    if let Err(error) = event(
        &mut log,
        serde_json::json!({"event":"finished","report":&report}),
    ) {
        report.add_audit_error(format!("final audit event could not be synced: {error}"));
    }
    Ok(report)
}

impl InstallReport {
    fn add_audit_error(&mut self, error: String) {
        self.error = Some(match self.error.take() {
            Some(existing) => format!("{existing}; {error}"),
            None => error,
        });
    }
}

fn verify_original_state(d: &mut impl Device, plan: &Plan) -> Result<()> {
    let (current, buffer) = d.current()?;
    if current != plan.original {
        return Err("Current preset identity changed after planning".into());
    }
    document::equivalent(&buffer, &plan.original_raw)
        .map_err(|error| format!("Original preset buffer changed since planning: {error}"))?;
    let saved = d
        .read_slot(current.setlist, current.slot)?
        .ok_or("Original saved preset disappeared")?;
    document::equivalent(&buffer, &saved)?;
    if !d
        .names(current.setlist)?
        .iter()
        .any(|(slot, name)| *slot == current.slot && name == &current.name)
    {
        return Err("Current preset name differs from its saved slot".into());
    }
    Ok(())
}

fn create_private_audit_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|e| e.to_string())
}

fn write_synced(path: &Path, contents: &[u8]) -> Result<()> {
    let mut file = fs::File::create(path).map_err(|e| e.to_string())?;
    file.write_all(contents)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_failure_preserves_verified_placement_counts() {
        let placement = Placement {
            name: "Tone".into(),
            setlist: 2,
            slot: 28,
            display: "08A".into(),
            sha256: "digest".into(),
        };
        let mut report = InstallReport {
            plan_id: "plan-test".into(),
            completed: vec![placement],
            failed_slot: Some(29),
            error: Some("device failure".into()),
            original_restored: false,
            audit_dir: PathBuf::new(),
            audit_durability: "best-effort local audit",
        };

        report.add_audit_error("final event sync failed".into());

        assert_eq!(report.completed.len(), 1);
        assert_eq!(report.completed[0].slot, 28);
        assert_eq!(report.failed_slot, Some(29));
        assert_eq!(
            report.error.as_deref(),
            Some("device failure; final event sync failed")
        );
    }
}
