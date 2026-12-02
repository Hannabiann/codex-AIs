use super::super::*;
use crate::db::fields::{Field as DbField, Record, Value as Data};
include!("field_comparison_cases.rs");

fn field(doc: usize, attr: u16) -> Value {
    let (text, caption, number, month, day, oid, annotation) = [
        ("2", "z", "2", 1, 31, 1900036190, "Zeta"),
        ("10", "a", "10", 2, 1, 1900036191, "Alpha"),
        ("2", "Z", "2", 1, 31, 1900036190, "Zeta"),
        ("02", "ё", "02", 1, 31, 1900036190, "Zeta"),
        ("2", "я", "2", 1, 31, 1900036190, "Zeta"),
    ][doc];
    let (kind, data, display) = match attr {
        4 => (2, Data::String(text.as_bytes().to_vec()), text.into()),
        32 => (2, Data::String(encoding_rs::WINDOWS_1251.encode(caption).0.into_owned()), caption.into()),
        17 => (3, Data::String(number.as_bytes().to_vec()), number.into()),
        5 => (1, Data::Date([0xea, 7, month, day]), format!("{day:02}.{month:02}.2026")),
        23 => (5, Data::Integer(oid), annotation.into()),
        _ => unreachable!(),
    };
    Value::StoredField(std::sync::Arc::new(document_fields::Field {
        display, oid: 1900036200 + doc as u32, scope: 0, index: 0,
        record: std::sync::Arc::new(Record { area: 7341, flags: 0,
            fields: vec![DbField { id: attr, wire_type: kind, value: data }].into() }),
    }))
}
fn expression(runtime: &mut Runtime<'_>, source: &str, binding: &str) -> String {
    for (doc, name) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        for attr in [4, 32, 17, 5, 23] {
            let prefix = format!("{name}.Attr({attr})");
            if source.contains(&prefix) {
                runtime.scopes[0].borrow_mut().insert(binding.into(), field(doc, attr));
                return source.replacen(&prefix, binding, 1);
            }
        }
    }
    source.replace("new Document(1900036191)", "other_document")
}
#[test]
fn field_comparisons_match_native_in_source_and_bytecode() {
    for &(name, left, right, expected) in CASES {
        for compiled in [false, true] {
            let mut runtime = Runtime::new("/test");
            runtime.scopes[0].borrow_mut().insert("other_document".into(), runtime.document(1900036191, 0));
            let left = expression(&mut runtime, left, "left_field");
            let right = expression(&mut runtime, right, "right_field");
            let mut source = format!("var x={left};var y={right};");
            for op in ["<", ">", "<=", ">=", "==", "==="] {
                source.push_str(&format!("try{{Output().PrintS(x{op}y);}}catch(e){{Output().PrintS('E');}}Output().PrintS('|');"));
            }
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(&source).unwrap()).unwrap()
            } else { parser::parse(&source).unwrap() };
            assert_eq!(runtime.run(&ast).unwrap(), expected, "{name}, compiled={compiled}");
        }
    }
}

#[test]
fn native_string_weights_cover_cp1251_without_collapsing_unicode() {
    let chars: Vec<_> = (0..=255u8).filter(|&b| b != 0x98).map(|byte|
        encoding_rs::WINDOWS_1251.decode(&[byte]).0.chars().next().unwrap()).collect();
    for pair in chars.windows(2) {
        assert!(super::cmp(&pair[0].to_string(), &pair[1].to_string()).is_lt(), "{pair:?}");
    }
    assert_ne!(super::cmp("🙂", "🙃"), std::cmp::Ordering::Equal);
}

#[test]
fn empty_fields_compare_to_empty_text_but_remain_present() {
    let record = std::sync::Arc::new(Record { area: 7341, flags: 0, fields: vec![
        DbField { id: 4, wire_type: 2, value: Data::String(Vec::new()) },
    ].into() });
    let stored = Value::StoredField(std::sync::Arc::new(document_fields::Field {
        display: String::new(), oid: 1, scope: 0, index: 0, record: record.clone(),
    }));
    let draft=document_write::Draft::new(0, Some((*record).clone())).handle();
    let writable = Value::WritableField(Rc::new(document_write::WritableField { identity:std::sync::Arc::new(()),
        epoch:draft.borrow().epoch.clone(), doc:draft.clone(), index: 0,
    }));
    for value in [stored, writable] {
        for compiled in [false, true] {
            let mut runtime = Runtime::new("/test");
            runtime.scopes[0].borrow_mut().insert("f".into(), value.clone());
            let source = "Output().PrintS(f==null,'|',null==f,'|',f!=null,'|',f=='','|',f<null,'|',f>=null,'|',f===f);";
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { parser::parse(source).unwrap() };
            assert_eq!(runtime.run(&ast).unwrap(), "False|False|True|True|False|True|True");
        }
    }
}
