use fretwire_core::fretwire_data::rmpv::Value;
mod common;
use common::{encode, encode_with_table};
use fretwire_mcp::{
    document::{self, Result},
    install::{self, Device, Identity, Source},
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
fn map(v: Vec<(i64, Value)>) -> Value {
    Value::Map(v.into_iter().map(|(k, v)| (Value::from(k), v)).collect())
}
fn fixture() -> Vec<u8> {
    let mut slots = vec![map(vec![(19, Value::from(8)), (20, Value::Nil)]); 20];
    slots[1] = map(vec![
        (19, Value::from(6)),
        (
            20,
            map(vec![
                (9, Value::from(1)),
                (24, map(vec![(25, Value::from(100))])),
                (10, Value::from(true)),
                (11, map(vec![(4, Value::Array(vec![Value::F32(0.5)]))])),
            ]),
        ),
    ]);
    let dsp = map(vec![(21, Value::from(0)), (22, Value::Array(slots))]);
    let scene = map(vec![
        (0, Value::from(true)),
        (1, Value::Array(vec![])),
        (2, Value::Array(vec![])),
        (3, Value::Array(vec![Value::from(true); 40])),
        (4, Value::from("BASE\0")),
        (5, Value::F32(100.)),
        (14, Value::from(true)),
        (11, Value::from(2)),
        (12, Value::from(0)),
    ]);
    let p = map(vec![
        (0, dsp.clone()),
        (1, dsp),
        (3, Value::Nil),
        (4, Value::Array(vec![])),
        (2, Value::Nil),
        (5, map(vec![(16, Value::F32(100.))])),
        (6, map(vec![(98, 1.into())])),
        (7, map(vec![(36, Value::from("P21\0"))])),
        (
            10,
            map(vec![
                (6, Value::from(1)),
                (10, Value::Array(vec![scene; 8])),
            ]),
        ),
    ]);
    encode(p)
}
fn set_map_key(value: &mut Value, key: i64, replacement: Value) {
    let Value::Map(entries) = value else {
        panic!("fixture must be a map")
    };
    let entry = entries
        .iter_mut()
        .find(|(k, _)| k.as_i64() == Some(key))
        .unwrap();
    entry.1 = replacement;
}
fn map_key_mut(value: &mut Value, key: i64) -> &mut Value {
    let Value::Map(entries) = value else {
        panic!("fixture field must be a map")
    };
    &mut entries
        .iter_mut()
        .find(|(candidate, _)| candidate.as_i64() == Some(key))
        .unwrap()
        .1
}
fn changed(raw: &[u8]) -> Vec<u8> {
    let mut p = document::parse(raw).unwrap().preset;
    set_map_key(&mut p, 5, Value::from("changed"));
    encode(p)
}
#[test]
fn duplicate_preset_keys_are_rejected() {
    let mut preset = document::parse(&fixture()).unwrap().preset;
    let Value::Map(entries) = &mut preset else {
        panic!("fixture preset must be a map")
    };
    entries.push((Value::from(5), Value::from("duplicate")));
    assert!(document::parse(&encode(preset)).is_err());
}
#[test]
fn source_requires_the_exact_floor_write_table() {
    let valid = document::parse(&fixture()).unwrap().to_stream(0);
    assert!(document::validate_source(&valid).is_ok());
    let malformed = encode_with_table(document::parse(&fixture()).unwrap().preset, true);
    assert!(document::validate_source(&malformed).is_err());
}
#[test]
fn fixture_write_table_handles_fixmap_and_map16() {
    let Value::Map(base_entries) = document::parse(&fixture()).unwrap().preset else {
        panic!("fixture preset must be a map");
    };
    for field_count in [15, 16] {
        let mut entries = base_entries.clone();
        entries.extend(
            (20..)
                .map(|key| (Value::from(key), Value::Nil))
                .take(field_count - entries.len()),
        );
        let source = encode(Value::Map(entries));
        assert!(
            document::validate_source(&source).is_ok(),
            "write table should match a preset with {field_count} top-level fields"
        );
    }
}
#[test]
fn readback_compares_snapshot_validity_and_custom_name_fields() {
    let raw = fixture();
    for field in [0, 14] {
        let mut preset = document::parse(&raw).unwrap().preset;
        let rows = map_key_mut(map_key_mut(&mut preset, 10), 10);
        let Value::Array(snapshots) = rows else {
            panic!()
        };
        set_map_key(&mut snapshots[1], field, Value::from(false));
        assert!(document::equivalent(&raw, &encode(preset)).is_err());
    }
}
#[test]
fn readback_ignores_only_active_selection_metadata() {
    let raw = fixture();
    let mut preset = document::parse(&raw).unwrap().preset;
    *map_key_mut(&mut preset, 6) = Value::Nil;
    *map_key_mut(map_key_mut(&mut preset, 10), 6) = Value::from(3);
    assert!(document::equivalent(&raw, &encode(preset)).is_ok());
}
struct Fake {
    slots: HashMap<(i64, i64), Vec<u8>>,
    names: HashMap<(i64, i64), String>,
    current: Identity,
    buffer: Vec<u8>,
    stages: usize,
    stage_writes: usize,
    saves: usize,
    fail_buffer: bool,
    fail_flash: bool,
    lose_second_save_ack: bool,
    race: bool,
    empty_reads: usize,
    cancellation: Arc<AtomicBool>,
    cancel_during_stage: bool,
    cancel_before_save: bool,
    cancel_after_first_save: bool,
    cancel_after_final_save: bool,
    selects: usize,
    edit_before_late_recheck: bool,
}
impl Fake {
    fn new() -> Self {
        let raw = fixture();
        let current = Identity {
            setlist: 2,
            slot: 1,
            name: "Original".into(),
            snapshot: Some(2),
        };
        Self {
            slots: HashMap::from([((2, 1), raw.clone())]),
            names: HashMap::from([((2, 1), "Original".into())]),
            current,
            buffer: raw,
            stages: 0,
            stage_writes: 0,
            saves: 0,
            fail_buffer: false,
            fail_flash: false,
            lose_second_save_ack: false,
            race: false,
            empty_reads: 0,
            cancellation: Arc::new(AtomicBool::new(false)),
            cancel_during_stage: false,
            cancel_before_save: false,
            cancel_after_first_save: false,
            cancel_after_final_save: false,
            selects: 0,
            edit_before_late_recheck: false,
        }
    }
}
impl Device for Fake {
    fn check_floor(&self) -> Result<()> {
        Ok(())
    }
    fn read_slot(&mut self, b: i64, s: i64) -> Result<Option<Vec<u8>>> {
        if s == 28 {
            self.empty_reads += 1;
            if self.race && self.empty_reads == 3 {
                return Ok(Some(fixture()));
            }
            if self.edit_before_late_recheck && self.empty_reads == 3 {
                self.buffer = changed(&self.buffer);
            }
        }
        Ok(self.slots.get(&(b, s)).cloned())
    }
    fn current(&mut self) -> Result<(Identity, Vec<u8>)> {
        Ok((self.current.clone(), self.buffer.clone()))
    }
    fn stage(
        &mut self,
        b: i64,
        s: i64,
        r: &[u8],
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>> {
        self.stages += 1;
        if self.cancel_during_stage {
            self.cancellation.store(true, Ordering::SeqCst);
        }
        if is_cancelled() {
            return Err("cancelled before stage write".into());
        }
        self.stage_writes += 1;
        self.current = Identity {
            setlist: b,
            slot: s,
            name: "New Preset".into(),
            snapshot: Some(0),
        };
        self.buffer = if self.fail_buffer {
            changed(r)
        } else {
            r.to_vec()
        };
        Ok(self.buffer.clone())
    }
    fn save(&mut self, b: i64, s: i64, n: &str, is_cancelled: &dyn Fn() -> bool) -> Result<()> {
        if self.cancel_before_save {
            self.cancellation.store(true, Ordering::SeqCst);
        }
        if is_cancelled() {
            return Err("cancelled before flash save".into());
        }
        self.saves += 1;
        if self.cancel_after_first_save && self.saves == 1 {
            self.cancellation.store(true, Ordering::SeqCst);
        }
        self.slots.insert(
            (b, s),
            if self.fail_flash {
                changed(&self.buffer)
            } else {
                self.buffer.clone()
            },
        );
        self.names.insert((b, s), n.into());
        if self.lose_second_save_ack && self.saves == 2 {
            return Err("simulated lost save acknowledgement".into());
        }
        if self.cancel_after_final_save && self.saves == 4 {
            self.cancellation.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
    fn names(&mut self, b: i64) -> Result<Vec<(i64, String)>> {
        Ok(self
            .names
            .iter()
            .filter(|((bank, _), _)| *bank == b)
            .map(|((_, s), n)| (*s, n.clone()))
            .collect())
    }
    fn select(&mut self, id: &Identity, _: &dyn Fn() -> bool) -> Result<()> {
        self.selects += 1;
        self.current = id.clone();
        self.buffer = self.slots[&(id.setlist, id.slot)].clone();
        Ok(())
    }
}
fn sources() -> Vec<Source> {
    (0..4)
        .map(|i| Source {
            name: format!("PH Tone {i}"),
            raw: fixture(),
        })
        .collect()
}
fn plan(d: &mut Fake) -> install::Plan {
    install::plan(
        d,
        format!(
            "test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ),
        1,
        2,
        28,
        sources(),
    )
    .unwrap()
}
fn run(d: &mut Fake, p: install::Plan) -> install::InstallReport {
    install::install(
        d,
        p,
        1,
        &std::env::temp_dir().join("helix-plugin-tests"),
        || false,
    )
    .unwrap()
}
#[test]
fn saves_four_and_restores_original_with_snapshot() {
    let mut d = Fake::new();
    let original = d.current.clone();
    let p = plan(&mut d);
    let r = run(&mut d, p);
    assert_eq!(r.completed.len(), 4);
    assert!(r.original_restored);
    assert_eq!(d.current, original);
    assert_eq!(d.saves, 4);
    let audit = std::fs::read_to_string(r.audit_dir.join("events.jsonl")).unwrap();
    let started: serde_json::Value = serde_json::from_str(audit.lines().next().unwrap()).unwrap();
    assert_eq!(started["event"], "started");
    assert_eq!(started["original"]["slot"], original.slot);
    assert_eq!(started["placements"].as_array().unwrap().len(), 4);
    assert!(
        r.audit_durability
            .contains("host power-loss durability is not guaranteed")
    );
}
#[test]
fn late_original_edit_refuses_before_destination_navigation() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.edit_before_late_recheck = true;
    let report = run(&mut d, p);
    assert!(
        report
            .error
            .as_deref()
            .unwrap()
            .contains("Original preset buffer changed")
    );
    assert_eq!(d.stages, 0);
    assert_eq!(d.saves, 0);
}
#[test]
fn cancellation_after_verified_save_stops_before_the_next_preset() {
    let mut d = Fake::new();
    d.cancel_after_first_save = true;
    let cancelled = Arc::clone(&d.cancellation);
    let p = plan(&mut d);
    let report = install::install(
        &mut d,
        p,
        1,
        &std::env::temp_dir().join("helix-plugin-tests"),
        || cancelled.load(Ordering::SeqCst),
    )
    .unwrap();
    assert_eq!(report.completed.len(), 1);
    assert!(report.error.as_deref().unwrap().contains("cancelled"));
    assert_eq!(d.saves, 1);
    assert_eq!(d.stages, 1);
}
#[test]
fn cancellation_during_final_save_skips_original_selection_restore() {
    let mut d = Fake::new();
    d.cancel_after_final_save = true;
    let cancelled = Arc::clone(&d.cancellation);
    let p = plan(&mut d);
    let report = install::install(
        &mut d,
        p,
        1,
        &std::env::temp_dir().join("helix-plugin-tests"),
        || cancelled.load(Ordering::SeqCst),
    )
    .unwrap();
    assert_eq!(report.completed.len(), 4);
    assert!(report.error.as_deref().unwrap().contains("cancelled"));
    assert_eq!(d.saves, 4);
    assert_eq!(d.selects, 0);
}
#[test]
fn cancellation_during_staging_prevents_save() {
    let mut d = Fake::new();
    d.cancel_during_stage = true;
    let cancelled = Arc::clone(&d.cancellation);
    let p = plan(&mut d);
    let report = install::install(
        &mut d,
        p,
        1,
        &std::env::temp_dir().join("helix-plugin-tests"),
        || cancelled.load(Ordering::SeqCst),
    )
    .unwrap();
    assert!(report.completed.is_empty());
    assert!(report.error.as_deref().unwrap().contains("cancelled"));
    assert_eq!(d.saves, 0);
    assert_eq!(d.stages, 1);
    assert_eq!(d.stage_writes, 0);
}
#[test]
fn cancellation_at_save_boundary_prevents_flash_write() {
    let mut d = Fake::new();
    d.cancel_before_save = true;
    let cancelled = Arc::clone(&d.cancellation);
    let p = plan(&mut d);
    let report = install::install(
        &mut d,
        p,
        1,
        &std::env::temp_dir().join("helix-plugin-tests"),
        || cancelled.load(Ordering::SeqCst),
    )
    .unwrap();
    assert!(report.completed.is_empty());
    assert!(report.error.as_deref().unwrap().contains("cancelled"));
    assert_eq!(d.stage_writes, 1);
    assert_eq!(d.saves, 0);
}
#[test]
fn saved_blank_is_not_empty() {
    let mut d = Fake::new();
    d.slots.insert((2, 28), fixture());
    assert!(install::plan(&mut d, "x".into(), 1, 2, 28, sources()).is_err());
    assert_eq!(d.stages, 0);
}
#[test]
fn occupied_after_plan_refuses_before_any_write() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.slots.insert((2, 30), fixture());
    assert!(install::install(&mut d, p, 1, std::path::Path::new("unused"), || false).is_err());
    assert_eq!(d.stages, 0);
}
#[test]
fn immediate_recheck_catches_race() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.race = true;
    let r = run(&mut d, p);
    assert!(r.error.is_some());
    assert_eq!(d.stages, 0);
}
#[test]
fn bad_buffer_never_saved() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.fail_buffer = true;
    let r = run(&mut d, p);
    assert!(r.error.is_some());
    assert_eq!(d.stages, 1);
    assert_eq!(d.saves, 0);
    assert!(!r.original_restored);
}
#[test]
fn bad_flash_stops_remaining_presets() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.fail_flash = true;
    let r = run(&mut d, p);
    assert_eq!(r.failed_slot, Some(28));
    assert_eq!(d.stages, 1);
    assert_eq!(d.saves, 1);
}
#[test]
fn edited_buffer_refuses_plan() {
    let mut d = Fake::new();
    d.buffer = changed(&d.buffer);
    assert!(install::plan(&mut d, "x".into(), 1, 2, 28, sources()).is_err());
}
#[test]
fn missing_or_invalid_active_snapshot_refuses_plan() {
    for snapshot in [None, Some(8)] {
        let mut d = Fake::new();
        d.current.snapshot = snapshot;
        assert!(install::plan(&mut d, "x".into(), 1, 2, 28, sources()).is_err());
        assert_eq!(d.stages, 0);
        assert_eq!(d.saves, 0);
    }
}
#[test]
fn edits_after_planning_refuse_install() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.buffer = changed(&d.buffer);
    assert!(install::install(&mut d, p, 1, std::path::Path::new("unused"), || false).is_err());
    assert_eq!(d.stages, 0);
}
#[test]
fn expiry_and_session_change_refuse() {
    let mut d = Fake::new();
    let mut p = plan(&mut d);
    p.created -= Duration::from_secs(601);
    assert!(install::install(&mut d, p, 1, std::path::Path::new("unused"), || false).is_err());
    let p = plan(&mut d);
    assert!(install::install(&mut d, p, 2, std::path::Path::new("unused"), || false).is_err());
}
#[test]
fn finds_full_aligned_banks_only() {
    let mut d = Fake::new();
    d.slots.insert((2, 31), fixture());
    assert_eq!(
        install::find_empty_banks(&mut d, 2, 2, 8).unwrap(),
        vec![9, 10]
    );
}
#[test]
fn invalid_addresses_rejected_without_writes() {
    let mut d = Fake::new();
    assert!(install::find_empty_banks(&mut d, 8, 1, 1).is_err());
    assert!(install::find_empty_banks(&mut d, 2, 0, 1).is_err());
    assert!(install::find_empty_banks(&mut d, 2, 4, 32).is_err());
}
#[test]
fn float_type_changes_are_not_ignored() {
    let raw = fixture();
    let mut p = document::parse(&raw).unwrap().preset;
    set_map_key(&mut p, 5, map(vec![(16, Value::from(100))]));
    assert!(document::equivalent(&raw, &encode(p)).is_err());
}

#[test]
fn extreme_addresses_return_errors() {
    let mut d = Fake::new();
    for bank in [i64::MIN, i64::MAX, 0, 33] {
        assert!(install::find_empty_banks(&mut d, 2, 1, bank).is_err());
    }
    assert!(install::find_empty_banks(&mut d, 2, usize::MAX, 1).is_err());
    assert!(install::plan(&mut d, "x".into(), 1, 2, i64::MAX - 3, sources()).is_err());
}

#[test]
fn unacknowledged_save_reports_only_verified_presets() {
    let mut d = Fake::new();
    let p = plan(&mut d);
    d.lose_second_save_ack = true;
    let r = run(&mut d, p);
    assert_eq!(r.completed.len(), 1);
    assert_eq!(r.completed[0].slot, 28);
    assert_eq!(r.failed_slot, Some(29));
    assert_eq!(
        r.error.as_deref(),
        Some("simulated lost save acknowledgement")
    );
    assert!(d.slots.contains_key(&(2, 29)));
    assert!(!d.slots.contains_key(&(2, 30)));
    assert!(!d.slots.contains_key(&(2, 31)));
    assert_eq!(d.stages, 2);
    assert_eq!(d.saves, 2);
    assert!(!r.original_restored);
}
#[test]
fn invalid_names_and_plan_paths_are_rejected() {
    let mut d = Fake::new();
    for name in ["", "A name over fifteen chars", "日本語"] {
        let mut items = sources();
        items[0].name = name.into();
        assert!(install::plan(&mut d, "x".into(), 1, 2, 28, items).is_err());
    }
    assert!(install::plan(&mut d, "../outside".into(), 1, 2, 28, sources()).is_err());
    assert_eq!(d.stages, 0);
}
#[test]
fn missing_snapshots_are_rejected() {
    let raw = fixture();
    let mut p = document::parse(&raw).unwrap().preset;
    set_map_key(&mut p, 10, map(vec![(10, Value::Array(vec![]))]));
    assert!(document::validate_source(&encode(p)).is_err());
}
#[test]
fn corrupted_source_fails_before_staging() {
    let mut d = Fake::new();
    let mut items = sources();
    items[0].raw = vec![0; 12];
    assert!(install::plan(&mut d, "x".into(), 1, 2, 28, items).is_err());
    assert_eq!(d.stages, 0);
}

#[test]
fn unsaved_name_is_preserved() {
    let mut d = Fake::new();
    d.current.name = "Renamed".into();
    assert!(install::plan(&mut d, "x".into(), 1, 2, 28, sources()).is_err());
    assert_eq!(d.stages, 0);
}
