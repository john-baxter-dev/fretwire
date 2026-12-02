use fretwire_core::fretwire_data::rmpv::Value;
mod common;
use common::{encode, encode_with_table};
use fretwire_mcp::{document, snapshot_stomps};
fn map(entries: Vec<(i64, Value)>) -> Value {
    Value::Map(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
}
fn at(v: &mut Value, key: i64) -> &mut Value {
    let Value::Map(m) = v else { panic!() };
    &mut m
        .iter_mut()
        .find(|(k, _)| k.as_i64() == Some(key))
        .unwrap()
        .1
}
fn list(v: &mut Value) -> &mut Vec<Value> {
    let Value::Array(a) = v else { panic!() };
    a
}
fn fixture(donor: bool) -> Value {
    let empty = Value::Array(vec![
        24.into(),
        false.into(),
        Value::Array(vec![0.into(); 7]),
    ]);
    let mut p = map(vec![
        (0, map(vec![(99, "tone sentinel".into())])),
        (1, map(vec![(99, "tone sentinel".into())])),
        (
            3,
            map(vec![(7, 2.into()), (8, Value::Array(vec![Value::Nil; 13]))]),
        ),
        (4, Value::Array(vec![])),
        (
            2,
            map(vec![
                (0, Value::Array(vec![0.into(); 24])),
                (1, Value::Array(vec![Value::Array(vec![0.into(); 7]); 24])),
            ]),
        ),
        (5, map(vec![(16, Value::F32(100.))])),
        (6, map(vec![(98, 1.into())])),
        (7, map(vec![(36, "P21\0".into())])),
        (
            10,
            map(vec![
                (6, Value::from(1)),
                (
                    10,
                    Value::Array(
                        (0..8)
                            .map(|i| {
                                map(vec![
                                    (0, Value::from(true)),
                                    (1, Value::Array(vec![empty.clone(); 19])),
                                    (2, Value::Array(vec![])),
                                    (3, Value::Array(vec![true.into(); 40])),
                                    (4, Value::from(format!("SCENE {}\0", i + 1))),
                                    (5, Value::F32(100.)),
                                    (11, Value::from(2)),
                                    (12, Value::from(0)),
                                    (14, Value::from(true)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]),
        ),
    ]);
    if donor {
        for i in 0..4 {
            let payload = Value::Array(vec![
                15.into(),
                0.into(),
                (i + 3).into(),
                (i + 3).into(),
                0.into(),
                0.into(),
                0.into(),
            ]);
            list(at(at(&mut p, 2), 0))[13 + i as usize] = 15.into();
            list(at(at(&mut p, 2), 1))[13 + i as usize] = payload.clone();
            list(at(at(&mut p, 3), 8))[7 + i as usize] = Value::Array(vec![map(vec![
                (10, 0.into()),
                (
                    11,
                    map(vec![
                        (0, 3.into()),
                        (5, "Snapshot\0".into()),
                        (7, true.into()),
                    ]),
                ),
                (12, true.into()),
                (13, true.into()),
                (14, "DONOR\0".into()),
                (16, 5.into()),
            ])]);
            let scene = &mut list(at(at(&mut p, 10), 10))[3];
            list(at(scene, 1))[i as usize] =
                Value::Array(vec![(13 + i).into(), true.into(), payload]);
        }
    }
    p
}
fn prepare(t: Value, d: Value, scene: usize) -> Result<Vec<u8>, String> {
    snapshot_stomps::prepare(&encode(t), &encode(d), scene)
}
#[test]
fn changes_only_four_assignments_and_commands_in_all_scenes() {
    let original = fixture(false);
    let mut p = document::parse(&prepare(original.clone(), fixture(true), 4).unwrap())
        .unwrap()
        .preset;
    for i in 0..4 {
        let b = &mut list(at(at(&mut p, 3), 8))[7 + i];
        let node = &mut list(b)[0];
        assert_eq!(
            at(node, 12),
            &true.into(),
            "snapshot switch must be momentary"
        );
        assert_eq!(at(node, 14), &Value::from(format!("SCENE {}\0", i + 1)));
        let payload = Value::Array(vec![
            15.into(),
            0.into(),
            (i as i64 + 3).into(),
            0.into(),
            0.into(),
            0.into(),
            0.into(),
        ]);
        assert_eq!(list(at(at(&mut p, 2), 1))[13 + i], payload);
        for scene in list(at(at(&mut p, 10), 10)) {
            assert_eq!(
                list(at(scene, 1))[i],
                Value::Array(vec![(13 + i as i64).into(), true.into(), payload.clone()])
            );
        }
    }
    let mut original = original;
    *at(&mut p, 2) = at(&mut original, 2).clone();
    *at(&mut p, 3) = at(&mut original, 3).clone();
    for (a, b) in list(at(at(&mut p, 10), 10))
        .iter_mut()
        .zip(list(at(at(&mut original, 10), 10)))
    {
        *at(a, 1) = at(b, 1).clone();
    }
    assert_eq!(p, original);
}
#[test]
fn refuses_occupied_switch_and_existing_commands() {
    let mut t = fixture(false);
    list(at(at(&mut t, 3), 8))[7] = false.into();
    assert!(prepare(t, fixture(true), 4).is_err());
    let mut t = fixture(false);
    list(at(at(&mut t, 2), 0))[0] = 1.into();
    assert!(prepare(t, fixture(true), 4).is_err());
    let mut t = fixture(false);
    let scene = &mut list(at(at(&mut t, 10), 10))[7];
    list(at(scene, 1))[18] = Value::Nil;
    assert!(prepare(t, fixture(true), 4).is_err());
}
#[test]
fn rejects_wrong_scene_and_duplicate_donor_records() {
    for scene in [0, 1, 9] {
        assert!(prepare(fixture(false), fixture(true), scene).is_err());
    }
    let mut d = fixture(true);
    let s = &mut list(at(at(&mut d, 10), 10))[3];
    let rows = list(at(s, 1));
    rows[10] = rows[0].clone();
    assert!(prepare(fixture(false), d, 4).is_err());
}
#[test]
fn rejects_wrong_destination_and_non_snapshot_binding() {
    let mut d = fixture(true);
    list(&mut list(at(at(&mut d, 2), 1))[13])[2] = 9.into();
    assert!(prepare(fixture(false), d, 4).is_err());
    let mut d = fixture(true);
    let node = &mut list(&mut list(at(at(&mut d, 3), 8))[7])[0];
    *at(at(node, 11), 0) = 1.into();
    assert!(prepare(fixture(false), d, 4).is_err());
}
#[test]
fn rejects_malformed_shapes_labels_and_other_devices() {
    let mut t = fixture(false);
    *at(&mut t, 3) = Value::Nil;
    assert!(prepare(t, fixture(true), 4).is_err());
    let mut t = fixture(false);
    *at(&mut list(at(at(&mut t, 10), 10))[0], 4) = "BAD\0NAME\0".into();
    assert!(prepare(t, fixture(true), 4).is_err());
    let mut t = fixture(false);
    *at(at(&mut t, 7), 36) = "P33\0".into();
    assert!(prepare(t, fixture(true), 4).is_err());
}
#[test]
fn refuses_reapplication() {
    let out = prepare(fixture(false), fixture(true), 4).unwrap();
    assert!(snapshot_stomps::prepare(&out, &encode(fixture(true)), 4).is_err());
}
#[test]
fn refuses_malformed_floor_write_tables() {
    let target = encode_with_table(fixture(false), true);
    assert!(snapshot_stomps::prepare(&target, &encode(fixture(true)), 4).is_err());
    let donor = encode_with_table(fixture(true), true);
    assert!(snapshot_stomps::prepare(&encode(fixture(false)), &donor, 4).is_err());
}
#[test]
fn refuses_incomplete_snapshot_rows() {
    let valid = encode(fixture(false));
    let mut malformed = document::parse(&valid).unwrap().preset;
    list(at(at(&mut malformed, 10), 10))[0] = Value::Nil;
    assert!(document::equivalent(&valid, &encode(malformed)).is_err());

    let mut malformed = document::parse(&valid).unwrap().preset;
    let first = &mut list(at(at(&mut malformed, 10), 10))[0];
    let Value::Map(fields) = first else { panic!() };
    fields.retain(|(key, _)| key.as_i64() != Some(14));
    assert!(document::equivalent(&valid, &encode(malformed)).is_err());
}
