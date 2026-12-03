use fretwire_core::fretwire_data::rmpv::{Value, encode::write_value};

pub fn encode(preset: Value) -> Vec<u8> {
    encode_with_table(preset, false)
}

pub fn encode_with_table(preset: Value, malformed_table: bool) -> Vec<u8> {
    const KEYS: [i64; 9] = [0, 1, 3, 4, 2, 5, 6, 7, 10];
    let Value::Map(entries) = &preset else {
        panic!("fixture preset must be a map")
    };
    let mut magic = vec![];
    write_value(&mut magic, &Value::from("l6-helix\0")).unwrap();
    let mut header_placeholder = vec![];
    write_value(&mut header_placeholder, &Value::Binary(vec![0; 48])).unwrap();
    let map_at = (magic.len() + header_placeholder.len()) as u32;
    let mut map_bytes = vec![];
    write_value(&mut map_bytes, &preset).unwrap();
    let mut entry_bytes = vec![];
    let mut key_offsets = vec![];
    for (key, value) in entries {
        if let Some(key) = key.as_i64()
            && KEYS.contains(&key)
        {
            key_offsets.push((key, entry_bytes.len()));
        }
        write_value(&mut entry_bytes, key).unwrap();
        write_value(&mut entry_bytes, value).unwrap();
    }
    let map_header_len = map_bytes.len() - entry_bytes.len();
    let entries_at = map_at as usize + map_header_len;
    let total_len = map_at as usize + map_bytes.len();
    let mut offsets = vec![map_at];
    for key in KEYS {
        let (_, relative_offset) = key_offsets.iter().find(|(found, _)| *found == key).unwrap();
        offsets.push((entries_at + relative_offset) as u32);
    }
    if malformed_table {
        offsets[1] += 1;
    }
    offsets.push(total_len as u32);
    offsets.push(total_len as u32);
    let mut header = Vec::with_capacity(48);
    for offset in offsets {
        header.extend(offset.to_le_bytes());
    }

    let mut blob = Vec::new();
    write_value(&mut blob, &Value::from("l6-helix\0")).unwrap();
    write_value(&mut blob, &Value::Binary(header)).unwrap();
    blob.extend(map_bytes);
    let mut body = Vec::new();
    write_value(
        &mut body,
        &Value::Map(vec![(104.into(), Value::Binary(blob))]),
    )
    .unwrap();
    let mut stream = vec![0; 4];
    stream.extend((body.len() as u32).to_le_bytes());
    stream.extend(body);
    stream
}
