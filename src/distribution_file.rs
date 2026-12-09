//! Request guards for the stored judge-blocking form. Its bytecode owns the
//! UI, validation, judge selection and INNForJudges.xml serialization.
use super::{compiled_token, form, reply, Reply};
use crate::{db::Db4Engine, ks::runtime::request_file::Guard, server::RequestContext};

pub(in crate::vm) fn begin(
    engine: &Db4Engine,
    request: &RequestContext,
) -> Result<(Guard, Option<Reply>), String> {
    let root = engine
        .volumes
        .first()
        .and_then(|v| v.path.parent())
        .ok_or("Нет корня базы")?;
    let guard = Guard::begin(&root.join("INNForJudges.xml"), request.method == "POST")?;
    let error = if !matches!(request.method.as_str(), "GET" | "HEAD" | "POST") {
        Some(reply(405, "Требуется GET или POST".into()))
    } else if request.method != "POST" {
        None
    } else if form(request, "codex_token") != Some(compiled_token(request)?.as_str()) {
        Some(reply(403, "Откройте форму заново".into()))
    } else if form(request, "codex_version") != Some(guard.version().as_str()) {
        Some(reply(
            409,
            "Настройки изменены другим пользователем. Откройте страницу заново.".into(),
        ))
    } else {
        None
    };
    Ok((guard, error))
}
pub(in crate::vm) fn decorate(
    guard: &Guard,
    request: &RequestContext,
    body: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let mut html = crate::db::decode(&body);
    // A password/error page is not the editable settings form.
    if let Some(start) = html.find("<form name=\"nm__form\"") {
        let end = start
            + html[start..]
                .find('>')
                .ok_or("Штатная форма не завершена")?
            + 1;
        html.insert_str(end, &format!("<input type=\"hidden\" name=\"codex_token\" value=\"{}\"><input type=\"hidden\" name=\"codex_version\" value=\"{}\">", compiled_token(request)?, guard.version()));
    }
    Ok(encoding_rs::WINDOWS_1251.encode(&html).0.into_owned())
}
