//! Write boundary for the registry toolbar's group editor. The stored KS
//! program owns the form, fields, defaults and all actual DB4 operations.
use crate::{db::Db4Engine, ks::runtime::Runtime, server::RequestContext};
use std::collections::HashMap;

type Reply = (Vec<u8>, u16, Vec<(String, String)>);

fn error(code: u16, message: &str) -> Option<Reply> {
    Some((
        message.as_bytes().to_vec(),
        code,
        vec![
            ("Content-Type".into(), "text/plain; charset=utf-8".into()),
            ("Cache-Control".into(), "no-store".into()),
        ],
    ))
}

fn number(s: &str) -> Option<u32> {
    s.parse::<u32>()
        .ok()
        .filter(|id| *id != 0 && s.bytes().all(|c| c.is_ascii_digit()))
}

pub(super) fn guard(
    engine: &Db4Engine,
    request: &RequestContext,
    runtime: &mut Runtime<'_>,
) -> Result<Option<Reply>, String> {
    let query = request.target.split_once('?').map_or("", |(_, s)| s);
    if matches!(request.method.as_str(), "GET" | "HEAD") {
        for pair in query.split('&').skip(1) {
            let key = crate::server::percent_decode(pair.split('=').next().unwrap_or(""))?;
            if key.eq_ignore_ascii_case("fser") {
                return Ok(error(405, "Для сохранения группы требуется POST."));
            }
        }
        return Ok(None);
    }
    if let Some(reply) = super::distribution::guard_child(engine, request)? {
        return Ok(Some(reply));
    }
    if request.method != "POST"
        || request.user.is_none()
        || !query
            .trim_end_matches('&')
            .eq_ignore_ascii_case("regGroupRegistry")
        || !request.uploads.is_empty()
    {
        return Ok(error(400, "Откройте настройки группы реестров заново."));
    }
    let mut fields = HashMap::new();
    for (k, v) in &request.form {
        let valid = match k.as_str() {
            "fser" | "a9" => v == "1",
            "fnew" | "fdel" => v.is_empty() || v == "1",
            "numdoc" | "a4" => v.is_empty() || number(v).is_some(),
            "a3" | "a5" | "a6" | "a10" => v.is_empty() || v.split(';').all(|s| number(s).is_some()),
            "a1" => true,
            _ => false,
        };
        if !valid || fields.insert(k.as_str(), v.as_str()).is_some() {
            return Ok(error(400, "Проверьте параметры группы реестров."));
        }
    }
    let field = |k: &str| fields.get(k).copied().unwrap_or("");
    let delete = field("fdel") == "1";
    let copy = field("fnew") == "1";
    if field("fser") != "1" || (delete && copy) || !fields.contains_key("numdoc") {
        return Ok(error(400, "Не указано действие с группой реестров."));
    }

    // KS uses two different forms. With a closed generator only per-group
    // overrides in config.db4 are allowed. Do not reinterpret an old form
    // after the administrator changed the mount permissions.
    let writable = runtime.writable_volumes()?.iter().any(|v| {
        v.name
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("generator.db4"))
    });
    if writable != fields.contains_key("a1")
        || writable != fields.contains_key("a3")
        || (!writable && (delete || copy || fields.contains_key("a9")))
    {
        return Ok(error(
            409,
            "Проверьте режим доступа к тому реестров и откройте форму заново.",
        ));
    }
    if let Some(oid) = number(field("numdoc")) {
        if !runtime
            .read_loaded_document(oid)?
            .is_some_and(|doc| doc.area == 6372)
        {
            return Ok(error(
                409,
                "Группа реестров не найдена. Выберите её заново.",
            ));
        }
    } else if delete || !writable {
        return Ok(error(
            400,
            "Сначала выберите группу реестров для редактирования.",
        ));
    }
    if !delete {
        if writable && (field("a1").trim().is_empty() || field("a3").is_empty()) {
            return Ok(error(
                400,
                "Заполните наименование и состав группы реестров.",
            ));
        }
        let Some(id) = number(field("a4")) else {
            return Ok(error(400, "Выберите реестр по умолчанию."));
        };
        if !runtime
            .read_loaded_document(id)?
            .is_some_and(|doc| doc.area == 6350)
        {
            return Ok(error(
                409,
                "Реестр по умолчанию не найден. Выберите его заново.",
            ));
        }
    }
    runtime.allow_document_writes(writable);
    Ok(None)
}
