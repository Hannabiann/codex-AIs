use super::*;
use crate::db::schema::{Area, Field as DefField};

#[test]
fn script_titles_require_unindexed_bodies_and_keep_document_guard() {
    let mut schema = Schema::default();
    schema.areas.insert(900, Area {
        id: 900, flags: 0, name: "URL".into(), fields: BTreeMap::from([
            (1, DefField { id: 1, kind: 2, flags: 1, reference: 0, name: "Наименование".into() }),
            (3, DefField { id: 3, kind: 4, flags: 0, reference: 0, name: "Скрипт".into() }),
        ]),
    });
    let mut record = Record { area: 900, flags: 0, fields: vec![
        Field { id: 1, wire_type: 2, value: Value::String(b"Alpha Probe".to_vec()) },
        Field { id: 3, wire_type: 4, value: Value::Text(b"body must not become a title word".to_vec()) },
    ].into() };
    assert_eq!(title(&record, &schema).unwrap(), BTreeSet::from([b"ALPHA".to_vec(), b"PROBE".to_vec()]));
    assert!(legacy_title(&record, &schema).is_err());
    schema.areas.get_mut(&900).unwrap().fields.get_mut(&3).unwrap().flags = 32;
    assert!(title(&record, &schema).is_err(), "indexed bodies require their own frequency model");
    let mut document = schema.areas.remove(&900).unwrap();
    document.id = 7341;
    document.fields.get_mut(&3).unwrap().flags = 0;
    schema.areas.insert(7341, document);
    record.area = 7341;
    assert!(title(&record, &schema).is_err(), "ordinary documents stay excluded even without a body flag");
}
