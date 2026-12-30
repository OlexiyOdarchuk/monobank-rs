use super::Cursor;

#[test]
fn empty_and_replayed_polls_do_not_write_flash() {
    let mut cursor = Cursor::new(100);
    assert_eq!(cursor.from(), 100);
    assert!(cursor.checkpoint().unwrap().is_none());

    cursor.observe(100, "first");
    let bytes = cursor.checkpoint().unwrap().unwrap();
    assert!(cursor.checkpoint().unwrap().is_none());

    let mut rebooted = Cursor::decode(&bytes).unwrap();
    assert!(!rebooted.is_new(100, "first"));
    assert!(!rebooted.is_new(99, "older"));
    rebooted.observe(100, "first");
    rebooted.observe(99, "older");
    assert!(rebooted.checkpoint().unwrap().is_none());
}

#[test]
fn a_late_row_at_the_inclusive_boundary_extends_the_saved_ids() {
    let mut cursor = Cursor::decode(br#"{"from":100,"ids":["a"]}"#).unwrap();
    assert!(cursor.is_new(100, "b"));
    cursor.observe(100, "b");
    let bytes = cursor.checkpoint().unwrap().unwrap();
    let rebooted = Cursor::decode(&bytes).unwrap();
    assert_eq!(rebooted.from(), 100);
    assert!(!rebooted.is_new(100, "a"));
    assert!(!rebooted.is_new(100, "b"));
    assert!(rebooted.is_new(100, "c"));
}

#[test]
fn only_the_newest_second_survives_regardless_of_arrival_order() {
    for rows in [
        [(103, "a"), (103, "b"), (101, "c")],
        [(101, "c"), (103, "b"), (103, "a")],
        [(103, "b"), (101, "c"), (103, "a")],
    ] {
        let saved = Cursor::new(100);
        let mut pending = saved.clone();
        for (time, id) in rows {
            assert!(saved.is_new(time, id));
            pending.observe(time, id);
        }
        assert_eq!(saved.from(), 100);
        let bytes = pending.checkpoint().unwrap().unwrap();
        let rebooted = Cursor::decode(&bytes).unwrap();
        assert_eq!(rebooted.from(), 103);
        assert!(!rebooted.is_new(103, "a"));
        assert!(!rebooted.is_new(103, "b"));
        assert!(rebooted.is_new(103, "c"));
        assert!(rebooted.is_new(104, "a"));
    }
}

#[test]
fn invalid_flash_records_are_rejected() {
    for record in [
        b"".as_slice(),
        b"\xff",
        br#"{"from":100,"ids":["a"]"#,
        br#"{"from":100}"#,
        br#"{"from":100,"ids":[0]}"#,
        br#"{"from":100,"ids":["a"]}junk"#,
    ] {
        assert!(Cursor::decode(record).is_err());
    }
}

#[test]
fn the_flash_limit_applies_to_the_whole_record_without_truncating_ids() {
    let mut cursor = Cursor::new(100);
    cursor.observe(101, &"a".repeat(1024));
    assert!(cursor.checkpoint().is_err());

    let record = format!(r#"{{"from":101,"ids":["{}"]}}"#, "a".repeat(1024));
    assert!(Cursor::decode(record.as_bytes()).is_err());
}
