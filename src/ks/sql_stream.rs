//! SQL getters return detached streams. File metadata belongs to each
//! occurrence, and the stream outlives both the cursor and its current row.
use super::{array, document_fields, Fault, InputStream, Value};
use crate::db::fields::{Field, Record, Value as Stored};

#[path = "sql_text_stream.rs"]
mod text;

pub(super) fn method(key: &str) -> bool {
    matches!(
        key,
        "read"
            | "readByte"
            | "readLine"
            | "reset"
            | "copyTo"
            | "Print"
            | "PrintS"
            | "write"
            | "writeByte"
            | "skip"
            | "crc"
            | "Flush"
            | "remove"
            | "readBytes"
            | "readLineUtf8"
    )
}

pub(super) fn builtin(key: &str) -> bool {
    method(key)
        || matches!(
            key,
            "length"
                | "position"
                | "textMode"
                | "CharSet"
                | "Escape"
                | "escapeStr"
                | "FileName"
                | "ModifyTime"
                | "constructor"
                | "prototype"
                | "valueOf"
        )
}

pub(super) fn for_call(stream: &std::rc::Rc<InputStream>, key: String) -> Result<Value, Fault> {
    if method(&key) {
        return Ok(Value::ReadStreamMethod(stream.clone(), key));
    }
    if builtin(&key) {
        return Err(Fault::api(7010, ""));
    }
    super::shared_graph::refresh(&stream.properties)?;
    let stored = stream.properties.borrow().get(&key).cloned();
    if key == "toString" && stored.is_none() {
        return Ok(Value::ReadStreamMethod(stream.clone(), key));
    }
    super::sql_properties::callable(stored)
}

#[derive(Debug)]
pub(super) enum Source {
    Empty,
    Field { name: String, modified: u32 },
}

impl Source {
    pub(super) fn property(&self, key: &str) -> Result<Value, Fault> {
        match (self, key) {
            (Self::Field { name, .. }, "FileName") => Ok(Value::String(name.clone().into())),
            (Self::Field { modified, .. }, "ModifyTime") => document_fields::file_date(*modified),
            _ => Ok(Value::Null),
        }
    }
}

pub(super) fn empty() -> Value {
    InputStream::from_bytes(Vec::new(), Some(Source::Empty))
}

fn stream(field: &Field) -> Result<Value, Fault> {
    let (bytes, source) = match &field.value {
        Stored::Text(_) | Stored::TextWithMetadata { .. } => (
            text::render(field)?,
            Source::Field {
                name: String::new(),
                modified: 0,
            },
        ),
        Stored::Binary { data, file, kind } if *kind != Some(3) => {
            let (name, modified) = match file {
                Some(f) => (crate::db::decode(&f.name), f.timestamp),
                None => (String::new(), 0),
            };
            (data.clone(), Source::Field { name, modified })
        }
        _ => {
            return Err(Fault::api(
                668,
                "Ошибка выполнения SQL HY004 \nОшибочный тип операндов: FIELDSAVE()",
            ))
        }
    };
    Ok(InputStream::from_bytes(bytes, Some(source)))
}

pub(super) fn fields(record: &Record, id: u16, kind: u16, all: bool) -> Result<Value, Fault> {
    let mut items = record
        .fields
        .iter()
        .filter(|f| f.id == id && f.wire_type == kind);
    if !all {
        return items.next_back().map_or_else(|| Ok(empty()), stream);
    }
    let streams = items.map(stream).collect::<Result<Vec<_>, _>>()?;
    Ok(if streams.is_empty() {
        Value::Null
    } else {
        array(streams)
    })
}
