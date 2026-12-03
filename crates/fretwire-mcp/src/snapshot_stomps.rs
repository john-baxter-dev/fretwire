use crate::document::{self, Result};
use fretwire_core::fretwire_data::{rmpv::Value, stream::map_get};

fn field(v: &Value, key: i64) -> Result<&Value> {
    map_get(v, key).ok_or_else(|| format!("Missing field {key}"))
}
fn field_mut(v: &mut Value, key: i64) -> Result<&mut Value> {
    let Value::Map(entries) = v else {
        return Err("Expected map".into());
    };
    let mut matching = entries.iter_mut().filter(|(k, _)| k.as_i64() == Some(key));
    let value = &mut matching.next().ok_or("Missing field")?.1;
    if matching.next().is_some() {
        return Err("Duplicate field".into());
    }
    Ok(value)
}
fn array(v: &Value, len: usize) -> Result<&Vec<Value>> {
    v.as_array()
        .filter(|v| v.len() == len)
        .ok_or_else(|| format!("Expected array of {len}"))
}
fn array_mut(v: &mut Value, len: usize) -> Result<&mut Vec<Value>> {
    let Value::Array(a) = v else {
        return Err("Expected array".into());
    };
    if a.len() != len {
        return Err(format!("Expected array of {len}"));
    }
    Ok(a)
}
fn payload(destination: usize, release: usize) -> Value {
    Value::Array(vec![
        15.into(),
        0.into(),
        (destination as i64 + 3).into(),
        (release as i64).into(),
        0.into(),
        0.into(),
        0.into(),
    ])
}
fn scene_rows(preset: &Value) -> Result<&Vec<Value>> {
    array(field(field(preset, 10)?, 10)?, 8)
}
/// Prepare momentary FS8–FS11 snapshot commands, with no release action.
/// The donor scene must contain the validated, fully populated type-15 records.
/// This function never opens USB; its result still requires staged and saved readback.
pub fn prepare(target: &[u8], donor: &[u8], donor_snapshot: usize) -> Result<Vec<u8>> {
    if !(1..=8).contains(&donor_snapshot) {
        return Err("Donor snapshot must be 1–8".into());
    }
    let mut target = document::parse(target)?;
    let donor = document::parse(donor)?;
    document::validate_floor_write_table(&target)?;
    document::validate_floor_write_table(&donor)?;
    let commands = field(&target.preset, 2)?;
    if array(field(commands, 0)?, 24)?
        .iter()
        .any(|v| v.as_i64() != Some(0))
        || array(field(commands, 1)?, 24)?
            .iter()
            .any(|v| v != &Value::Array(vec![0.into(); 7]))
    {
        return Err("Target has existing or unsupported Command Center data".into());
    }
    let empty = Value::Array(vec![
        24.into(),
        false.into(),
        Value::Array(vec![0.into(); 7]),
    ]);
    for scene in scene_rows(&target.preset)? {
        if array(field(scene, 1)?, 19)?.iter().any(|v| v != &empty) {
            return Err("Target has existing per-snapshot commands".into());
        }
    }
    let bindings = array(field(field(&target.preset, 3)?, 8)?, 13)?;
    if bindings[7..11].iter().any(|v| !v.is_nil()) {
        return Err("FS8–FS11 must be unassigned".into());
    }
    let donor_commands = field(&donor.preset, 2)?;
    let donor_scene = &scene_rows(&donor.preset)?[donor_snapshot - 1];
    let records = array(field(donor_scene, 1)?, 19)?;
    for i in 0..4 {
        let command = 13 + i;
        let source_payload = &array(field(donor_commands, 1)?, 24)?[command];
        if array(field(donor_commands, 0)?, 24)?[command].as_i64() != Some(15)
            || source_payload != &payload(i, i + 3)
        {
            return Err("Donor must have the verified FS8–FS11 snapshot 1–4 mapping".into());
        }
        let matches: Vec<_> = records
            .iter()
            .filter(|v| {
                v.as_array().and_then(|r| r.first()).and_then(Value::as_i64) == Some(command as i64)
            })
            .collect();
        if matches.len() != 1 {
            return Err("Missing or duplicate donor scene command".into());
        }
        let row = array(matches[0], 3)?;
        if row[1].as_bool().is_none() || &row[2] != source_payload {
            return Err("Donor scene must contain full type-15 payloads".into());
        }
        let mut binding = array(field(field(&donor.preset, 3)?, 8)?, 13)?[7 + i].clone();
        let node = &mut array_mut(&mut binding, 1)?[0];
        if field(node, 10)?.as_i64() != Some(0)
            || field(field(node, 11)?, 0)?.as_i64() != Some(3)
            || field(field(node, 11)?, 5)?.as_str() != Some("Snapshot\0")
        {
            return Err("Donor switch must contain only a Snapshot node".into());
        }
        let name = field(&scene_rows(&target.preset)?[i], 4)?
            .as_str()
            .ok_or("Snapshot name is not text")?;
        let name = name
            .strip_suffix('\0')
            .ok_or("Snapshot name must be NUL terminated")?;
        if name.is_empty() || name.len() > 16 || !name.bytes().all(|c| (32..127).contains(&c)) {
            return Err("Snapshot label must be 1–16 printable ASCII characters".into());
        }
        let label = Value::from(format!("{name}\0"));
        const SWITCH_MOMENTARY: i64 = 12;
        *field_mut(node, SWITCH_MOMENTARY)? = true.into();
        *field_mut(node, 13)? = true.into();
        *field_mut(node, 14)? = label;
        array_mut(field_mut(field_mut(&mut target.preset, 3)?, 8)?, 13)?[7 + i] = binding;
        array_mut(field_mut(field_mut(&mut target.preset, 2)?, 0)?, 24)?[command] = 15.into();
        array_mut(field_mut(field_mut(&mut target.preset, 2)?, 1)?, 24)?[command] = payload(i, 0);
        for scene in array_mut(field_mut(field_mut(&mut target.preset, 10)?, 10)?, 8)? {
            let mut record = matches[0].clone();
            array_mut(&mut record, 3)?[2] = payload(i, 0);
            array_mut(field_mut(scene, 1)?, 19)?[i] = record;
        }
    }
    let candidate = target.to_stream(0);
    document::validate_floor_write_table(&document::parse(&candidate)?)?;
    Ok(candidate)
}
