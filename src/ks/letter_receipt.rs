//! Capabilities for a POSTed postal status. The mounted KS decides the
//! status, the repository directory and the fields to change. The client
//! cannot select the document, PDF, queue row or archive filename separately.
use super::Runtime;
use crate::{db::fields::Record, server::RequestContext};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};

pub(super) struct Attachment {
    letter: u32,
    document: u32,
    pdf: u32,
    pdf_area: u16,
    link: u16,
    file: u16,
    ordinal: usize,
    staged: RefCell<Option<PathBuf>>,
    occupied: Cell<bool>,
    written: Cell<bool>,
    linked: Cell<bool>,
}

fn number(record: &Record, id: u16) -> Option<u32> {
    record
        .integer(id)
        .or_else(|| std::str::from_utf8(record.string(id)?).ok()?.parse().ok())
        .filter(|&n| n != 0)
}
fn refers_to(field: &crate::db::fields::Field, oid: u32) -> bool {
    use crate::db::fields::Value;
    match &field.value {
        Value::Integer(n) => *n == oid,
        Value::String(s) => s.as_slice() == oid.to_string().as_bytes(),
        _ => false,
    }
}

impl Runtime<'_> {
    pub(crate) fn prepare_letter_receipt(
        &mut self,
        request: &RequestContext,
    ) -> Result<Option<(u16, &'static str)>, String> {
        let Some((7367, oid)) = self.receipt_target else {
            return Ok(None);
        };
        let host = self
            .dbhost
            .as_ref()
            .ok_or("Missing receipt database")?
            .borrow();
        let Some(letter) = host.read(0, oid)? else {
            // Status callbacks are retried by the postal service after a
            // volume rotation.  kodweb treats a callback for an already
            // removed letter as an idempotent no-op and answers 204.  Keep
            // uploads strict because an archive cannot be linked without a
            // live letter, while a status-only callback has nothing to save.
            if request.uploads.is_empty() {
                return Ok(Some((204, "")));
            }
            return Ok(Some((
                404,
                "Письмо не найдено в подключённых томах. Статус не сохранён.",
            )));
        };
        if letter.area != 7367
            || letter.integer(1024) != Some(oid)
            || letter.string(43) != Some(b"55")
        {
            return Ok(Some((
                409,
                "Указанный объект не является электронным заказным письмом.",
            )));
        }
        if request.uploads.is_empty() {
            return Ok(None);
        }
        let missing = Some((
            409,
            "У письма нет доступной копии PDF. Ответ и статус не сохранены.",
        ));
        let Some(document) = number(&letter, host.attribute(0, oid, "Документ")?) else {
            return Ok(missing);
        };
        let Some(doc) = host.read(0, document)? else {
            return Ok(missing);
        };
        let Some(pdf) = number(&doc, host.attribute(0, document, "Копия PDF")?) else {
            return Ok(missing);
        };
        let Some(copy) = host.read(0, pdf)? else {
            return Ok(missing);
        };
        let link = host.attribute(0, pdf, "Ссылка на письмо")?;
        let file = host.attribute(0, pdf, "Файлы ответов")?;
        self.letter_attachment = Some(Attachment {
            letter: oid,
            document,
            pdf,
            pdf_area: copy.area,
            link,
            file,
            ordinal: 1 + copy.fields.iter().filter(|f| f.id == link).count(),
            staged: RefCell::new(None),
            occupied: Cell::new(false),
            written: Cell::new(false),
            linked: Cell::new(false),
        });
        Ok(None)
    }

    pub(super) fn receipt_queue(&self, scope: u32, area: u16) -> bool {
        self.letter_attachment
            .as_ref()
            .is_some_and(|a| a.linked.get())
            && scope != 0
            && self
                .dbhost
                .as_ref()
                .and_then(|host| host.borrow().shared_schema(scope).ok())
                .is_some_and(|schema| {
                    schema
                        .area("Очередь файлов на экспорт")
                        .is_some_and(|a| a.id == area)
                })
    }

    pub(super) fn receipt_related_write(
        &self,
        scope: u32,
        oid: u32,
        before: Option<&Record>,
        after: &Record,
    ) -> bool {
        let Some(a) = &self.letter_attachment else {
            return false;
        };
        if a.staged.borrow().is_none() {
            return false;
        }
        if scope == 0 && oid == a.pdf && after.area == a.pdf_area {
            let Some(old) = before else { return false };
            // External ZIP receipts keep a one-byte placeholder paired with the link.
            // Remove only the new pair and compare the entire remaining document.
            let mut expected = old.clone();
            crate::db::writer::canonicalize(&mut expected);
            let last = |id| after.fields.iter().rposition(|f| f.id == id);
            let (Some(link), Some(file)) = (last(a.link), last(a.file)) else {
                return false;
            };
            let marker = matches!(&after.fields[file].value,
                crate::db::fields::Value::Binary { data, file, .. }
                    if data == b"0" && file.as_ref().is_none_or(|f| f.name.is_empty() && f.source.is_empty()));
            let linked = refers_to(&after.fields[link], a.letter);
            let rest = after
                .fields
                .iter()
                .enumerate()
                .filter_map(|(i, f)| (i != link && i != file).then_some(f))
                .eq(expected.fields.iter());
            return rest && linked && marker;
        }
        if !self.receipt_queue(scope, after.area) {
            return false;
        }
        let Some(schema) = self
            .dbhost
            .as_ref()
            .and_then(|h| h.borrow().shared_schema(scope).ok())
        else {
            return false;
        };
        let Some(area) = schema.areas.get(&after.area) else {
            return false;
        };
        let has = |record: &Record, name, target| {
            area.fields
                .values()
                .find(|f| f.name == name)
                .is_some_and(|attr| number(record, attr.id) == Some(target))
        };
        let related = |record: &Record| {
            has(record, "Письмо", a.letter) && has(record, "Документ к делу", a.document)
        };
        related(after) && before.is_none_or(related)
    }

    pub(super) fn receipt_wrote(&self, scope: u32, oid: u32) {
        if let Some(a) = &self.letter_attachment {
            if scope == 0 && oid == a.pdf {
                a.linked.set(true);
            }
            if scope == 0 && oid == a.letter {
                a.written.set(true);
            }
        }
    }

    // Only the ordinary, configured attachment repository reaches this point.
    // The archive remains in the same transaction as the PDF and the letter.
    pub(super) fn check_receipt_path(&self, path: &Path) -> Result<(), String> {
        let a = self.letter_attachment.as_ref().ok_or("Missing receipt")?;
        if a.staged.borrow().is_some()
            || path.file_name().and_then(|s| s.to_str())
                != Some(&format!("{}-{}.zip", a.letter, a.ordinal))
            || path
                .parent()
                .and_then(Path::file_name)
                .and_then(|s| s.to_str())
                != Some(&a.document.to_string())
        {
            return Err("Unexpected electronic letter archive path".into());
        }
        if path
            .try_exists()
            .map_err(|e| format!("Receipt archive lookup: {e}"))?
        {
            a.occupied.set(true);
            return Err("Receipt archive already exists".into());
        }
        Ok(())
    }

    pub(crate) fn receipt_archive_occupied(&self) -> bool {
        self.letter_attachment
            .as_ref()
            .is_some_and(|a| a.occupied.get())
    }

    pub(super) fn stage_receipt(&self, path: &Path) -> Result<PathBuf, String> {
        self.check_receipt_path(path)?;
        let a = self.letter_attachment.as_ref().ok_or("Missing receipt")?;
        let staged = crate::db::writer::cascade::archive(path)?
            .ok_or("Receipt requires an active transaction")?;
        a.staged.replace(Some(staged.clone()));
        Ok(staged)
    }

    pub(crate) fn verify_letter_attachment(&self, request: &RequestContext) -> Result<(), String> {
        let Some(a) = &self.letter_attachment else {
            return Ok(());
        };
        let staged = a.staged.borrow();
        let path = staged.as_ref().ok_or("No archive saved for this receipt")?;
        if !a.linked.get() || !a.written.get() {
            return Err("Incomplete receipt: status or PDF reference was not saved".into());
        }
        let [upload] = request.uploads.as_slice() else {
            return Err("Missing receipt upload".into());
        };
        if !crate::db::writer::matches_image(path, &upload.data)? {
            return Err("Receipt archive differs from upload".into());
        }
        Ok(())
    }
}
