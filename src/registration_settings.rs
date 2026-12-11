use super::{message, RequestContext, Response};
use crate::db::{writer::counters, Db4Engine};
use std::sync::OnceLock;

fn token() -> Result<&'static str, String> {
    static TOKEN: OnceLock<Result<String, String>> = OnceLock::new();
    TOKEN
        .get_or_init(|| crate::settings::nonce().map_err(|e| e.to_string()))
        .as_deref()
        .map_err(Clone::clone)
}

pub(super) fn save(
    engine: &Db4Engine,
    request: &RequestContext,
    authorization: Option<&str>,
) -> Response {
    if request.method != "POST" {
        return message("405 Method Not Allowed", "Требуется POST");
    }
    let Some(admin) = engine.resolve_virtual_dir("/admin/") else {
        return message("403 Forbidden", "Отсутствует каталог администратора");
    };
    if !matches!(
        crate::auth::check(engine, admin, authorization),
        Ok(crate::auth::Access::Authenticated(_))
    ) {
        return message("403 Forbidden", "Требуются права администратора");
    }
    let get = |name| {
        let mut found = request.form.iter().filter(|(k, _)| k == name);
        let (_, v) = found.next()?;
        found.next().is_none().then_some(v.as_str())
    };
    if !token()
        .ok()
        .is_some_and(|t| Some(t) == get("codex_counter_token"))
    {
        return message("403 Forbidden", "Откройте форму настроек заново");
    }
    let number = |name| {
        get(name)
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|v| v.parse::<u32>().ok())
    };
    let (Some(case), Some(incoming), Some(old_case), Some(old_incoming)) = (
        number("regdoc_numberdelo"),
        number("regdoc_numbervhod"),
        number("codex_previous_case"),
        number("codex_previous_incoming"),
    ) else {
        return message("400 Bad Request", "Оба номера должны быть целыми числами");
    };
    if [case, incoming]
        .iter()
        .any(|v| !(1..=i32::MAX as u32).contains(v))
    {
        return message("400 Bad Request", "Номер должен быть от 1 до 2147483647");
    }
    let result = (|| {
        let registry = &engine.registry;
        let oid = |name| {
            registry
                .query(registry.root, name)?
                .map(|entry| entry.oid)
                .ok_or_else(|| format!("Отсутствует счётчик {name}"))
        };
        let ids = [oid(counters::NAMES[0])?, oid(counters::NAMES[1])?];
        let path = &engine.volumes.first().ok_or("config.db4 отсутствует")?.path;
        counters::save(
            path,
            registry.root,
            ids,
            [old_case, old_incoming],
            [case, incoming],
        )
    })();
    match result {
        Ok(()) => Response {
            status: "303 See Other",
            mime: "text/plain",
            body: Vec::new(),
            location: Some("/20a?adminsettings&mode=1&id=4".into()),
            headers: Vec::new(),
        },
        Err(e) => message("409 Conflict", e),
    }
}
