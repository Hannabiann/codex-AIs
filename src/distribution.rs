//! Editor for the court distribution settings stored under the /20a path key.
use crate::{
    auth,
    db::{self, Db4Engine},
    ks::runtime::Runtime,
    server::RequestContext,
};
#[path = "distribution_file.rs"]
pub(super) mod blocking;

type Reply = (Vec<u8>, u16, Vec<(String, String)>);
fn compiled_token(request: &RequestContext) -> Result<String, String> {
    static TOKENS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u32, String>>> =
        std::sync::OnceLock::new();
    let user = request.user.as_ref().ok_or("Требуется вход")?;
    let mut tokens = TOKENS
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "Таблица сеансов недоступна")?;
    if let std::collections::hash_map::Entry::Vacant(e) = tokens.entry(user.oid) {
        e.insert(crate::settings::nonce().map_err(|e| e.to_string())?);
    }
    Ok(tokens[&user.oid].clone())
}
fn compiled_version(engine: &Db4Engine, runtime: &Runtime) -> Result<String, String> {
    let mut hash = crc32fast::Hasher::new();
    hash.update(
        &std::fs::read(&engine.volumes.first().ok_or("Нет конфигурации")?.path)
            .map_err(|e| e.to_string())?,
    );
    if let Some(r) = runtime.distribution_document()? {
        for f in r.fields.iter().filter(|f| f.id == 4) {
            hash.update(crate::document::bytes(f)?);
        }
    }
    Ok(format!("{:08x}", hash.finalize()))
}
pub(super) fn guard_compiled(
    engine: &Db4Engine,
    runtime: &Runtime,
    request: &RequestContext,
) -> Result<Option<Reply>, String> {
    if request.method == "POST" {
        if form(request, "codex_token") != Some(compiled_token(request)?.as_str()) {
            return Ok(Some(reply(403, "Откройте форму заново".into())));
        }
        if form(request, "codex_version") != Some(compiled_version(engine, runtime)?.as_str()) {
            return Ok(Some(reply(
                409,
                "Настройки изменились. Откройте форму заново.".into(),
            )));
        }
    }
    Ok(None)
}
pub(super) fn decorate_compiled(
    engine: &Db4Engine,
    runtime: &Runtime,
    request: &RequestContext,
    body: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let mut html = db::decode(&body);
    let start = html.find("<form ").ok_or("Штатная форма отсутствует")?;
    let end = start
        + html[start..]
            .find('>')
            .ok_or("Штатная форма не завершена")?
        + 1;
    html.insert_str(end,&format!("<input type=\"hidden\" name=\"codex_token\" value=\"{}\"><input type=\"hidden\" name=\"codex_version\" value=\"{}\">",compiled_token(request)?,compiled_version(engine,runtime)?));
    Ok(encoding_rs::WINDOWS_1251.encode(&html).0.into_owned())
}
fn reply(code: u16, html: String) -> Reply {
    let bytes = encoding_rs::WINDOWS_1251.encode(&html).0.into_owned();
    (
        bytes,
        code,
        vec![("Cache-Control".into(), "no-store".into())],
    )
}
fn form<'a>(request: &'a RequestContext, name: &str) -> Option<&'a str> {
    let mut it = request.form.iter().filter(|(k, _)| k == name);
    let v = it.next()?.1.as_str();
    it.next().is_none().then_some(v)
}
pub(super) fn guard_child(
    engine: &Db4Engine,
    request: &RequestContext,
) -> Result<Option<Reply>, String> {
    let admin = engine
        .resolve_virtual_dir("/admin/")
        .ok_or("Каталог администратора отсутствует")?;
    if !matches!(
        auth::check(engine, admin, request.authorization.as_deref())?,
        auth::Access::Authenticated(_)
    ) {
        return Ok(Some(reply(403, "Требуются права администратора".into())));
    }
    // The native child script loads libassign and checks its additional password.
    // Loading it here as well would register the same KS module twice.
    Ok(None)
}
