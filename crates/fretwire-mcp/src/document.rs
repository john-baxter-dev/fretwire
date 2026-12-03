use fretwire_core::fretwire_data::{
    rmpv::Value,
    stream::{PresetStream, map_get},
};
use sha2::{Digest, Sha256};

pub type Result<T> = std::result::Result<T, String>;
const FLOOR_WRITE_TABLE_KEYS: &[i64] = &[0, 1, 3, 4, 2, 5, 6, 7, 10];

pub fn parse(raw: &[u8]) -> Result<PresetStream> {
    let p = PresetStream::parse(raw).map_err(|e| e.to_string())?;
    if p.device_model().as_deref() != Some("P21") {
        return Err("Only Helix Floor/P21 preset documents are supported".into());
    }
    validate_unique_map_keys(&p.preset)?;
    Ok(p)
}

fn validate_unique_map_keys(value: &Value) -> Result<()> {
    match value {
        Value::Map(entries) => {
            for (index, (key, value)) in entries.iter().enumerate() {
                if entries[..index].iter().any(|(previous, _)| previous == key) {
                    return Err("Preset contains a duplicate map key".into());
                }
                validate_unique_map_keys(value)?;
            }
        }
        Value::Array(values) => {
            for value in values {
                validate_unique_map_keys(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn digest(raw: &[u8]) -> String {
    format!("{:x}", Sha256::digest(raw))
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| {
                    y.iter()
                        .find(|(q, _)| q == k)
                        .is_some_and(|(_, w)| equal(v, w))
                })
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return false;
            }
            x.iter().zip(y).all(|(v, w)| equal(v, w))
        }
        (Value::F32(x), Value::F32(y)) => {
            x.is_finite() && y.is_finite() && (*x - *y).abs() <= 1e-6_f32.max(x.abs() * 1e-6)
        }
        (Value::F64(x), Value::F64(y)) => {
            x.is_finite() && y.is_finite() && (*x - *y).abs() <= 1e-6_f64.max(x.abs() * 1e-6)
        }
        _ => a == b,
    }
}

pub fn equivalent(a: &[u8], b: &[u8]) -> Result<()> {
    let a = parse(a)?;
    let b = parse(b)?;
    validate_snapshot_rows(&a.preset)?;
    validate_snapshot_rows(&b.preset)?;
    let mut a = a.preset;
    let mut b = b.preset;
    remove_map_key(&mut a, 6);
    remove_map_key(&mut b, 6);
    remove_nested_map_key(&mut a, 10, 6)?;
    remove_nested_map_key(&mut b, 10, 6)?;
    if !equal(&a, &b) {
        return Err("Readback differs in preset contents; stopping".into());
    }
    Ok(())
}

fn validate_snapshot_rows(preset: &Value) -> Result<()> {
    let group = map_get(preset, 10).ok_or("missing snapshots")?;
    let rows = map_get(group, 10)
        .and_then(Value::as_array)
        .ok_or("missing snapshot rows")?;
    if rows.len() != 8 {
        return Err("Expected all eight Floor snapshots".into());
    }
    for (index, row) in rows.iter().enumerate() {
        if !matches!(row, Value::Map(_)) {
            return Err(format!("Snapshot {} is not a map", index + 1));
        }
        for key in [0, 1, 2, 3, 4, 5, 11, 12, 14] {
            if map_get(row, key).is_none() {
                return Err(format!("Snapshot {} is missing field {key}", index + 1));
            }
        }
        if map_get(row, 0).and_then(Value::as_bool).is_none()
            || map_get(row, 14).and_then(Value::as_bool).is_none()
        {
            return Err(format!(
                "Snapshot {} has invalid validity or custom-name flags",
                index + 1
            ));
        }
        for key in [1, 2, 3] {
            if map_get(row, key).and_then(Value::as_array).is_none() {
                return Err(format!(
                    "Snapshot {} field {key} is not an array",
                    index + 1
                ));
            }
        }
        if map_get(row, 4).and_then(Value::as_str).is_none() {
            return Err(format!("Snapshot {} name is not text", index + 1));
        }
    }
    Ok(())
}

fn remove_map_key(value: &mut Value, key: i64) {
    if let Value::Map(entries) = value {
        entries.retain(|(entry_key, _)| entry_key.as_i64() != Some(key));
    }
}

fn remove_nested_map_key(value: &mut Value, parent: i64, key: i64) -> Result<()> {
    let Value::Map(entries) = value else {
        return Err("Expected preset map".into());
    };
    let group = entries
        .iter_mut()
        .find(|(entry_key, _)| entry_key.as_i64() == Some(parent))
        .map(|(_, group)| group)
        .ok_or(format!("missing preset group {parent}"))?;
    remove_map_key(group, key);
    Ok(())
}

pub fn validate_source(raw: &[u8]) -> Result<()> {
    let p = parse(raw)?;
    validate_floor_write_table(&p)?;
    equivalent(raw, raw)?;
    let mut blocks = 0;
    for dsp in [0, 1] {
        let slots = map_get(&p.preset, dsp)
            .and_then(|d| map_get(d, 22))
            .and_then(Value::as_array)
            .ok_or("missing DSP slots")?;
        if slots.len() != 20 {
            return Err("Expected 20 slots per DSP".into());
        }
        for slot in slots {
            if map_get(slot, 19).and_then(Value::as_i64) == Some(6) {
                blocks += 1;
                let c = map_get(slot, 20).ok_or("missing block content")?;
                let model = map_get(c, 24)
                    .and_then(|v| map_get(v, 25))
                    .and_then(Value::as_i64)
                    .ok_or("missing model")?;
                // Floor 3.80/Helix.sym model 141 is FX Loop 1; device-authored class is 9.
                if model == 141 && map_get(c, 9).and_then(Value::as_i64) != Some(9) {
                    return Err(
                        "FX Loop 1 has an invalid known converter class; use a device-read export"
                            .into(),
                    );
                }
            }
        }
    }
    if blocks == 0 {
        return Err("Source contains no effects; refusing an empty preset installation".into());
    }
    Ok(())
}

pub fn validate_floor_write_table(preset: &PresetStream) -> Result<()> {
    if preset.has_offset_table_for(FLOOR_WRITE_TABLE_KEYS) {
        Ok(())
    } else {
        Err("Preset is missing the validated Helix Floor write table".into())
    }
}
