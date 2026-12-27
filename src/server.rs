use crate::{
    db::{Db4Engine, VirtualDir},
    shutdown,
    vm,
};
use std::{collections::HashMap, sync::Arc};
#[path = "registration_settings.rs"]
pub(crate) mod registration;
#[path = "static_cache.rs"]
mod static_cache;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
#[path = "http_stream.rs"]
pub(crate) mod streaming;
pub struct Response {
    pub status: &'static str,
    pub mime: &'static str,
    pub body: Vec<u8>,
    pub location: Option<String>,
    pub headers: Vec<(String, String)>,
}
#[derive(Clone, Default)]
pub struct RequestContext {
    pub response_stream: Option<streaming::Sender>,
    pub target: String,
    // The peer comes from accept(), never a client-controlled forwarding header.
    pub client_ip: Option<std::net::Ipv4Addr>,
    pub script_headers: Vec<(String, String)>,
    pub if_none_match: String,
    pub user: Option<crate::auth::User>,
    pub form: Vec<(String, String)>,
    pub uploads: Vec<crate::http_form::Upload>,
    pub monitor: Option<(Arc<crate::monitor::Monitor>, u64)>,
    pub method: String,
    pub protocol: String,
    // Transient legacy KS input; never added to monitor/history or diagnostics.
    pub authorization: Option<String>,
    pub body: Vec<u8>,
}
fn message(status: &'static str, body: impl Into<String>) -> Response {
    Response {
        status,
        mime: "text/plain; charset=utf-8",
        body: body.into().into_bytes(),
        location: None,
        headers: Vec::new(),
    }
}
/// Default response of a virtual KS catalogue when no body was written.
/// The padding is part of the legacy HTTP body (also used by old clients).
pub(crate) fn empty_error_body(code: u16) -> Vec<u8> {
    let title = match code {
        400 => "Bad request",
        401 => "Access denied",
        403 => "Forbidden",
        404 => "Object not found",
        405 => "Method not allowed",
        406 => "Not acceptable",
        409 => "Conflict",
        410 => "Gone",
        500 => "Internal server error",
        501 => "Not implemented",
        502 => "Bad gateway",
        503 => "Service unavailable",
        _ => "",
    };
    format!("<HTML><HEAD></HEAD><BODY><H2>{title}{:2048}</H2><P></BODY></HTML>\r\n", "").into_bytes()
}
pub(crate) fn percent_decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() {
                return Err("invalid percent escape".into());
            }
            let digit = |b: u8| (b as char).to_digit(16).map(|v| v as u8);
            let a = digit(b[i + 1]).ok_or("invalid percent escape")?;
            let c = digit(b[i + 2]).ok_or("invalid percent escape")?;
            out.push(a * 16 + c);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    // UTF-8 URLs and legacy CP1251 query values both occur in this application.
    let s = String::from_utf8(out.clone()).unwrap_or_else(|_| crate::db::decode(&out));
    if s.chars().any(|c| c.is_control()) {
        return Err("control character in URI".into());
    }
    Ok(s)
}
fn mime(name: &str, data: &[u8]) -> &'static str {
    if crate::document::has_rtf_header(data) {
        "application/rtf"
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "image/gif"
    } else if data.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if name.to_lowercase().ends_with(".css") || name.eq_ignore_ascii_case("mp_css") {
        "text/css; charset=windows-1251"
    } else if name.to_lowercase().ends_with(".js") || name.eq_ignore_ascii_case("mp_js") {
        "application/javascript; charset=windows-1251"
    } else if name.to_lowercase().ends_with(".html") || name.to_lowercase().ends_with(".htm") {
        "text/html; charset=windows-1251"
    } else {
        "application/octet-stream"
    }
}
fn redirect(target: &str) -> Response {
    if target.chars().any(|c| c.is_control()) {
        return message(
            "500 Internal Server Error",
            "Invalid redirect configuration",
        );
    }
    let location = if target.starts_with('/')
        || target.starts_with("http://")
        || target.starts_with("https://")
    {
        target.to_string()
    } else {
        format!("/{target}")
    };
    Response {
        status: "301 Moved Permanently",
        mime: "text/plain",
        body: Vec::new(),
        location: Some(location),
        headers: Vec::new(),
    }
}
fn physical_path(
    engine: &Db4Engine,
    dir: &VirtualDir,
    path: &str,
) -> Result<std::path::PathBuf, Response> {
    use std::path::{Component, Path};
    let data_root = engine
        .volumes
        .first()
        .and_then(|v| v.path.parent())
        .ok_or_else(|| message("422 Unprocessable Content", "data root missing"))?;
    let mapping = dir.mapped_to.replace('\\', "/");
    let relative = path
        .get(dir.path.trim_end_matches('/').len()..)
        .unwrap_or("")
        .trim_start_matches('/');
    if relative.contains(['\\', ':'])
        || Path::new(relative)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(message("403 Forbidden", "Invalid resource path"));
    }
    let folder = data_root
        .join(mapping)
        .canonicalize()
        .map_err(|e| message("422 Unprocessable Content", e.to_string()))?;
    if !folder.starts_with(data_root) {
        return Err(message(
            "403 Forbidden",
            "Resource directory outside data root",
        ));
    }
    let candidate = folder.join(if relative.is_empty() {
        "index.html"
    } else {
        relative
    });
    let file = match candidate.canonicalize() {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(message("404 Not Found", "Resource not found"))
        }
        Err(e) => return Err(message("422 Unprocessable Content", e.to_string())),
    };
    if !file.starts_with(&folder) {
        return Err(message(
            "403 Forbidden",
            "Resource outside configured directory",
        ));
    }
    Ok(file)
}
fn physical_resource(engine: &Db4Engine, dir: &VirtualDir, path: &str) -> Result<Response, String> {
    use std::io::Read;
    let file = match physical_path(engine, dir, path) {
        Ok(file) => file,
        Err(response) => return Ok(response),
    };
    let extension = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match extension.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" => "application/javascript",
        "png" => "image/png",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        _ => {
            return Ok(message(
                "403 Forbidden",
                "Only public web resources are supported",
            ))
        }
    };
    let reader = std::fs::File::open(&file).map_err(|e| e.to_string())?;
    let meta = reader.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
        return Err("resource file size/type limit".into());
    }
    let mut body = Vec::with_capacity(meta.len() as usize);
    reader
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() > 16 * 1024 * 1024 {
        return Err("resource file grew beyond limit".into());
    }
    Ok(Response {
        status: "200 OK",
        mime,
        body,
        location: None,
        headers: Vec::new(),
    })
}
fn object_name(path: &str, query: &str, dir: &VirtualDir) -> Result<String, String> {
    let tail = path.get(dir.path.trim_end_matches('/').len()..).unwrap_or("").trim_matches('/');
    let selector = if tail.is_empty() {
        query.split('&').find(|s| !s.is_empty()).unwrap_or("")
    } else {
        tail.split('/').next().unwrap_or("")
    };
    let name = selector.split('=').next().unwrap_or("");
    Ok(if name.is_empty() { "default".into() } else { name.into() })
}
/// The stored resource may itself have a hierarchical name. A path that
/// does not name such a resource is a script followed by path parameters.
fn resource_path<'a>(path: &'a str, dir: &VirtualDir) -> Option<&'a str> {
    let tail = path.get(dir.path.trim_end_matches('/').len()..)?.trim_matches('/');
    (tail.contains('/') && !tail.contains('=')).then_some(tail)
}

/// The legacy document shell treats a frame request without an explicit
/// document number as the empty document (`nd=0`).  The stored KS handler
/// expects that binding to be present before it calls `MakeDoc`.  Normalize
/// only the three document-frame entry points, leaving arbitrary scripts and
/// their query strings unchanged.
fn normalize_document_frame_target(target: &str) -> String {
    let Some((path, query)) = target.split_once('?') else { return target.to_owned(); };
    let first = query.split('&').find(|part| !part.is_empty()).unwrap_or("");
    if !matches!(first.to_ascii_lowercase().as_str(), "d" | "hdoc" | "doc")
        || query.split('&').any(|part| part.split_once('=').is_some_and(|(key, _)| key.eq_ignore_ascii_case("nd")))
    {
        return target.to_owned();
    }
    format!("{path}?{query}&nd=0")
}

fn empty_document_shell() -> Response {
    let html = concat!(
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\">\x20\x20\n",
        "<HTML>\x20\x20\n",
        "<HEAD>\x20\x20\n",
        "<META HTTP-EQUIV=\"GENERATOR\" content=\"KODEKS HTTP\">\x20\x20\n",
        "<META HTTP-EQUIV=\"Content-Type\" content=\"text/html; CHARSET=windows-1251\">\n",
        "<TITLE>\x20\x20\n",
        "Без наименования\x20\x20\n",
        "</TITLE>\x20\x20\n",
        "\t<LINK rel=\"stylesheet\" type=\"text/css\" href=\"20a?styles.css\">\n",
        "</HEAD>\x20\x20\n\n",
        "<FRAMESET ROWS=51,* BORDER=0 FRAMEBORDER=\"NO\" FRAMESPACING=0 >\x20\x20\n",
        " <FRAME SRC=\"20a?bar&nd=0\" NAME=\"menu\" id=\"menu\" NORESIZE SCROLLING=\"NO\" MARGINWIDTH=4 MARGINHEIGHT=0 FRAMEBORDER=0>\x20\x20\n",
        " <FRAME SRC=\"20a?hdoc&nd=0\" NAME=\"hdoc\" id=\"hdoc\" FRAMEBORDER=1>\x20\x20\n",
        " <NOFRAMES>\x20\x20\n",
        "  Ваш браузер не поддерживает фреймы\x20\x20\n",
        " </NOFRAMES>\x20\x20\n",
        "</FRAMESET>\x20\x20\n",
        "</HTML>\x20\x20\n",
    );
    Response {
        status: "200 OK",
        mime: "text/html; charset=windows-1251",
        body: encoding_rs::WINDOWS_1251.encode(html).0.into_owned(),
        location: None,
        headers: Vec::new(),
    }
}

#[cfg(test)]
mod document_frame_target_tests {
    use super::{empty_document_shell, normalize_document_frame_target};

    #[test]
    fn adds_empty_document_number_to_frame_shells() {
        assert_eq!(normalize_document_frame_target("/20a?d"), "/20a?d&nd=0");
        assert_eq!(normalize_document_frame_target("/20a?hdoc&prevDoc=1"), "/20a?hdoc&prevDoc=1&nd=0");
        assert_eq!(normalize_document_frame_target("/20a?doc&nd=7"), "/20a?doc&nd=7");
        assert_eq!(normalize_document_frame_target("/20a?statcard171"), "/20a?statcard171");
    }

    #[test]
    fn empty_shell_uses_windows_1251_bytes() {
        let body = empty_document_shell().body;
        assert!(body.windows(2).any(|w| w == [0xC1, 0xE5]));
        assert!(!String::from_utf8_lossy(&body).contains("&#65533;"));
    }
}

/// No global name fallback: requests cannot accidentally execute a module from another volume.
pub fn route(engine: &Db4Engine, target: &str) -> Response {
    if target == "/health" {
        return message(
            "200 OK",
            format!(
                "codex-AIs {}; HTTP listener ready; partial KS runtime; startup not checked",
                crate::product::version()
            ),
        );
    }
    match route_inner(
        engine,
        target,
        &mut |dir, record, name| vm::execute_with_startup(engine, dir, record, name),
        None,
        None,
    ) {
        Ok(r) => r,
        Err(e) => message("422 Unprocessable Content", e),
    }
}
fn route_inner(
    engine: &Db4Engine,
    target: &str,
    execute: &mut dyn FnMut(
        &VirtualDir,
        &crate::db::fields::Record,
        &str,
    ) -> Result<Vec<u8>, vm::VmError>,
    mut read_record: Option<
        &mut dyn FnMut(&VirtualDir, u32) -> Result<Option<crate::db::fields::Record>, String>,
    >,
    mut read_named: Option<
        &mut dyn FnMut(&VirtualDir, &str) -> Result<Option<crate::db::fields::Record>, String>,
    >,
) -> Result<Response, String> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = percent_decode(path)?;
    let Some(dir) = engine.resolve_virtual_dir(&path) else {
        return Ok(message("404 Not Found", "Virtual directory not found"));
    };
    if dir.kind == 2 {
        return Ok(redirect(&dir.mapped_to));
    }
    if dir.kind == 1 {
        return physical_resource(engine, dir, &path);
    }
    if dir.kind != 3 {
        return Ok(message(
            "501 Not Implemented",
            "Physical-directory hosting is not implemented in this reader build",
        ));
    }
    let mut params = HashMap::new();
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            params.insert(percent_decode(k)?, percent_decode(&v.replace('+', " "))?);
        }
    }
    let mut name = object_name(&path, query, dir)?;
    let root = path.trim_end_matches('/').eq_ignore_ascii_case(dir.path.trim_end_matches('/'));
    let first = query.split('&').find(|p| !p.is_empty()).unwrap_or("");
    let first_name = first.split('=').next().unwrap_or("");
    let has_nd = query.split('&').any(|part| {
        part.split_once('=')
            .map(|(key, _)| key.eq_ignore_ascii_case("nd"))
            .unwrap_or(false)
    });
    if root
        && matches!(first_name.to_ascii_lowercase().as_str(), "d" | "hdoc" | "doc")
        && !has_nd
    {
        return Ok(empty_document_shell());
    }
    if params.get("mode").map(String::as_str) == Some("4")
        && (name == "default" || root && first.contains('=') && matches!(name.as_str(), "mode" | "nd" | "na"))
    {
        let oid = params
            .get("nd")
            .ok_or("nd is required")?
            .parse::<u32>()
            .map_err(|_| "invalid nd")?;
        let attr = params
            .get("na")
            .ok_or("na is required")?
            .parse::<u16>()
            .map_err(|_| "invalid na")?;
        let record = if let Some(reader) = &mut read_record {
            reader(dir, oid)?
        } else {
            vm::read_with_startup(engine, dir, oid)?
        };
        if let Some(rec) = record {
            if let Some(data) = crate::document::resource_bytes(&rec, attr)? {
                return Ok(Response {
                    status: "200 OK",
                    mime: mime("", data),
                    body: data.to_vec(),
                    location: None,
                    headers: Vec::new(),
                });
            }
        }
        return Ok(message("404 Not Found", "Binary attribute not found"));
    }
    let record = if params.get("view").map(String::as_str) == Some("plain") {
        let oid = params
            .get("nd")
            .ok_or("plain view requires explicit nd")?
            .parse()
            .map_err(|_| "invalid nd")?;
        if let Some(reader) = &mut read_record {
            reader(dir, oid)?
        } else {
            engine.oid_for_dir(dir, oid)?
        }
    } else {
        let http = read_named.is_some();
        let mut lookup = |key: &str| {
            match engine.named(&dir.mapped_to, key)? {
                Some(r) => Ok(Some(r)),
                None => match &mut read_named {
                    Some(reader) => reader(dir, key),
                    None => vm::named_with_startup(engine, dir, key),
                },
            }
        };
        if let Some(resource) = resource_path(&path, dir) {
            if engine.named(&dir.mapped_to, resource)?.is_some_and(|r| r.area == 900) {
                name = resource.to_owned();
            }
        }
        let mut selected = lookup(&name)?;
        if http {
            // An explicit HTTP entry is in the public catalogue. Module
            // initializers and library routines are not HTTP entry points.
            // Only a missing query selector can fall back to the directory's
            // own default page. Preserve the URL supplied by the client.
            selected = selected.filter(|r| r.area == 900
                || root && name.eq_ignore_ascii_case("default") && r.area == 901);
            if selected.is_none() && root && !name.eq_ignore_ascii_case("default") {
                name = "default".to_owned();
                selected = lookup(&name)?.filter(|r| matches!(r.area, 900 | 901));
            }
        }
        selected
    };
    let Some(record) = record else {
        if read_named.is_some() && !root && !params.contains_key("view") {
            return Ok(Response {
                status: "404 Not Found",
                mime: "text/html",
                body: empty_error_body(404),
                location: None,
                headers: Vec::new(),
            });
        }
        return Ok(message(
            "404 Not Found",
            format!(
                "Object {name} not found in {} or its Base volumes",
                dir.mapped_to
            ),
        ));
    };
    if params.get("view").map(String::as_str) == Some("plain") {
        if !params.contains_key("nd") {
            return Err("plain view requires explicit nd".into());
        }
        let body = crate::document::plain_html(&record)?.into_bytes();
        return Ok(Response {
            status: "200 OK",
            mime: "text/html; charset=utf-8",
            body,
            location: None,
            headers: Vec::new(),
        });
    }
    if record.source().map(|s| !s.is_empty()).unwrap_or(false)
        && !matches!(record.area, 900 | 901)
        && record.code().is_none()
    {
        return Ok(message("501 Not Implemented","Document form rendering is not implemented. Explicit view=plain is available for internal text documents; the record is not executed as KS."));
    }
    if record.source().map(crate::document::has_rtf_header) == Some(true) {
        return Ok(message("501 Not Implemented","RTF document rendering requires the native document pipeline; this attribute is not executed as KS"));
    }
    if record.code().is_some() || record.source().map(|s| !s.is_empty()).unwrap_or(false) {
        return Ok(match execute(dir, &record, &name) {
            Ok(html) => Response {
                status: "200 OK",
                mime: if name.to_ascii_lowercase().ends_with(".js")
                    || name.eq_ignore_ascii_case("mp_js")
                {
                    "application/javascript; charset=windows-1251"
                } else if name.to_ascii_lowercase().ends_with(".css")
                    || name.eq_ignore_ascii_case("mp_css")
                {
                    "text/css; charset=windows-1251"
                } else {
                    // A KS script selects the charset in Output or in its HTML.
                    // Do not override a document's META declaration.
                    "text/html"
                },
                body: html,
                location: None,
                headers: Vec::new(),
            },
            Err(e) => message(
                if e.0.contains("KS throw:") {
                    "500 Internal Server Error"
                } else {
                    "501 Not Implemented"
                },
                e.0,
            ),
        });
    }
    // Only an actual binary field is a resource. Never use the largest field.
    if let Some(data) = crate::document::resource_bytes(&record, 4)? {
        return Ok(Response {
            status: "200 OK",
            mime: mime(&name, data),
            body: data.to_vec(),
            location: None,
            headers: Vec::new(),
        });
    }
    Ok(message("404 Not Found", "Object has no resource field 4"))
}
struct RequestJob {
    id: u64,
    request: RequestContext,
    authorization: Option<String>,
    reply: tokio::sync::oneshot::Sender<Response>,
    control: Arc<crate::execution::Control>,
    queued: Option<tokio::sync::OwnedSemaphorePermit>,
    background: Option<scheduled_exchange::Execution>,
}
#[path = "server_exchange_queue.rs"]
mod scheduled_exchange;
#[path = "server_admission.rs"]
mod admission;

struct Worker {
    sender: tokio::sync::mpsc::Sender<RequestJob>,
}
type WorkerInbox = Arc<std::sync::Mutex<tokio::sync::mpsc::Receiver<RequestJob>>>;
struct InterfaceBusy<'a>(&'a std::sync::atomic::AtomicUsize);
impl<'a> InterfaceBusy<'a> {
    fn enter(busy: &'a std::sync::atomic::AtomicUsize) -> Self {
        busy.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self(busy)
    }
}
impl Drop for InterfaceBusy<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

fn worker_channels(layout: crate::pool_layout::Layout, capacity: usize) -> (Vec<Worker>, Vec<WorkerInbox>) {
    let mut workers: Vec<Worker> = Vec::with_capacity(layout.total);
    let mut inboxes: Vec<WorkerInbox> = Vec::with_capacity(layout.total);
    for index in 0..layout.total {
        let receiver = layout.receiver(index);
        if receiver < index {
            workers.push(Worker { sender: workers[receiver].sender.clone() });
            inboxes.push(inboxes[receiver].clone());
        } else {
            let (sender, receiver) = tokio::sync::mpsc::channel(capacity);
            workers.push(Worker { sender });
            inboxes.push(Arc::new(std::sync::Mutex::new(receiver)));
        }
    }
    (workers, inboxes)
}
struct Dispatcher {
    layout: crate::pool_layout::Layout,
    workers: Vec<Worker>,
    queue: Arc<tokio::sync::Semaphore>,
    ais_paths: Vec<String>,
    word_dirs: Vec<VirtualDir>,
    owner_reserve: Arc<tokio::sync::Semaphore>,
    interface_reserve: Arc<tokio::sync::Semaphore>,
    static_cache: Arc<static_cache::Cache>,
    static_checks: Arc<tokio::sync::Semaphore>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    Owner,
    Interface,
    // A UI read which must stay off the Word owner even with two workers.
    IndependentUi,
    Heavy,
    Search,
}
impl Lane {
    fn label(self) -> &'static str {
        match self {
            Self::Owner => "Владелец",
            Self::Interface | Self::IndependentUi => "Интерфейс",
            Self::Heavy => "Тяжёлые",
            Self::Search => "Поиск",
        }
    }
}
fn next_job(
    primary: &WorkerInbox,
    search: Option<&WorkerInbox>,
    interface: Option<&WorkerInbox>,
) -> Result<RequestJob, tokio::sync::mpsc::error::TryRecvError> {
    // Release each lock before checking the other queue. The primary queue
    // always wins; an already executing UI request is never preempted.
    let next = primary.lock().unwrap().try_recv();
    match next {
        Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
            if let Some(search) = search {
                if let Ok(job) = search.lock().unwrap().try_recv() { return Ok(job); }
            }
            if let Some(interface) = interface {
                match interface.lock().unwrap().try_recv() {
                    Ok(job) => return Ok(job),
                    Err(_) => {}
                }
            }
            next
        }
        _ => next,
    }
}
fn notice_calculation(query: &str, request: &RequestContext) -> bool {
    // Only the explicit HTML calculation is read-only. Opening the form may
    // migrate column settings; save/clear and XML exports stay on the owner.
    if !request.uploads.is_empty() || (!request.body.is_empty() && request.form.is_empty()) {
        return false;
    }
    let mut values = HashMap::new();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let (Ok(key), Ok(value)) = (
            percent_decode(key),
            percent_decode(&value.replace('+', " ")),
        ) else {
            return false;
        };
        if matches!(key.as_str(), "go" | "goxml" | "mode") {
            values.insert(key, value);
        }
    }
    // Match KS request binding: form values follow and override query values.
    for (key, value) in &request.form {
        if matches!(key.as_str(), "go" | "goxml" | "mode") {
            values.insert(key.clone(), value.clone());
        }
    }
    matches!(values.get("go").map(String::as_str), Some("ok" | "OK"))
        && values.get("goxml").map(String::as_str) != Some("1")
        && matches!(
            values.get("mode").map(String::as_str),
            None | Some("" | "0")
        )
}
/// Database read phase of stock reports. Editors, imports, exchange and label
/// printing can write; a heavy lane alone does not imply a read-only report.
pub(crate) fn report_snapshot(dir: &VirtualDir, object: &str, request: &RequestContext) -> bool {
    if !dir.mapped_to.eq_ignore_ascii_case("spb.dbs") { return false; }
    let object = object.to_ascii_lowercase();
    if object == "deleteobject" { return deletion_preview(request); }
    if matches!(object.as_str(),
        "statistica1" | "statotchet1" | "statotchet111" | "statotchet221"
        | "statotchetbankr" | "statotchetbankr11" | "statotchetbankr16" | "statotchetbankr22"
        | "statotchet191" | "statnoreglament" | "statnoreglament2" | "statnoreglament24"
        | "checkstatcard2" | "checkstatcard3" | "statreportcard" | "stat3"
        | "dateandjudgeanshlag" | "busy_judges" | "reportforpostservices"
        // These reports assemble an area-zero document and read it back
        // through the RTF writer. All their document edits are temporary.
        | "defer" | "postpone" | "jointdefer" | "workloadofjudges"
    ) {
        return true;
    }
    let query = request.target.split_once('?').map_or("", |(_, q)| q);
    if object == "anshlag" { return notice_calculation(query, request); }
    if object == "regletters" {
        let path = percent_decode(request.target.split('?').next().unwrap_or("")).unwrap_or_default();
        if let Some(tail) = path.strip_prefix(dir.path.trim_end_matches('/')) {
            return lane(&format!("/20a{tail}?{query}"), request) == Lane::Heavy;
        }
    }
    false
}
/// Snapshot only the read-only preview; uncertain or repeated controls fall
/// back to the stored script. In particular fser=1 must never become read-only.
pub(crate) fn deletion_preview(request: &RequestContext) -> bool {
    if !matches!(request.method.as_str(), "GET" | "POST") { return false; }
    let query = request.target.split_once('?').map_or("", |(_, q)| q);
    let mut view = None;
    let mut execute = None;
    for (encoded, pairs) in [(true, query.split('&').filter_map(|p| p.split_once('=')).map(|(k,v)| (k.to_owned(),v.to_owned())).collect::<Vec<_>>()), (false, request.form.clone())] {
        let mut seen = std::collections::HashSet::new();
        for (key, value) in pairs {
            let (key, value) = if encoded {
                let (Ok(key), Ok(value)) = (percent_decode(&key), percent_decode(&value.replace('+', " "))) else { return false; };
                (key, value)
            } else { (key, value) };
            if key == "fview" || key == "fser" {
                if !seen.insert(key.clone()) { return false; }
                if key == "fview" { view = Some(value); } else { execute = Some(value); }
            }
        }
    }
    view.as_deref() == Some("1") && matches!(execute.as_deref(), None | Some("") | Some("0"))
}

impl RequestContext {
    /// HTTP access policy for DB4 editors. KS retains all object-level
    /// permissions, validation, duplicate checks and document writes.
    pub(crate) fn editor_write_allowed(
        &self,
        path: &str,
        command: &str,
        query: &[(String, String)],
    ) -> bool {
        if self.user.is_none() || !matches!(path, "/20a" | "/20a/") {
            return false;
        }
        let card = matches!(command, "statcard171" | "statcard111");
        if self.method == "POST" {
            return card || matches!(command, "ispravlenieForm" | "DeleteObject" | "mgmt");
        }
        // Only the creation link has write access via GET. An extra action
        // or mode must not inherit the editor's normal POST permissions.
        if !card
            || self.method != "GET"
            || query.len() != 2
            || !self.body.is_empty()
            || !self.form.is_empty()
            || !self.uploads.is_empty()
        {
            return false;
        }
        // Both names must be present in the two decoded fields. Check before
        // KS binds the parameters so duplicate names cannot mask each other.
        query.iter().any(|(k, v)| k.eq_ignore_ascii_case("newstatcard") && v == "ok")
            && query.iter().any(|(k, v)| {
                k.eq_ignore_ascii_case("prevdoc")
                    && v.bytes().all(|b| b.is_ascii_digit())
                    && v.parse::<u32>().is_ok_and(|oid| oid != 0)
            })
    }
}

/// The bankruptcy filter uses one POST for the report and a separate
/// submit button for saving two shared defaults. Never promote the report
/// or a mixed query/form request to a write transaction.
pub(crate) fn registry_settings_save(request: &RequestContext) -> bool {
    if request.method != "POST"
        || request.user.is_none()
        || !request.uploads.is_empty()
        || !matches!(
            request.target.trim_end_matches('&'),
            "/20a?reestr_bankrot" | "/20a/?reestr_bankrot"
        )
    {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    for (key, value) in &request.form {
        if !seen.insert(key.as_str()) {
            return false;
        }
        match (key.as_str(), value.as_str()) {
            ("mode", "0") | ("my_tag", "8") | ("save" | "nm_watch" | "nm_denial", "1") => {}
            (
                "jud_name" | "nm_staff" | "a5ch" | "a5d_1" | "a5m_1" | "a5y_1" | "a5d_2" | "a5m_2"
                | "a5y_2",
                _,
            ) => {}
            _ => return false,
        }
    }
    ["mode", "my_tag", "save"].iter().all(|k| seen.contains(k))
}
/// The registry menu opens a filter with just its name or object number.
/// The browser then loads a per-registry stylesheet from the same script.
/// The same entry point also runs SQL, exports Word and handles custom
/// scripts. Keep those and ambiguous requests on the report queue.
fn registry_ui_read(query: &str, name: &str) -> bool {
    fn valid_number(s: &str) -> bool {
        s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok_and(|id| id != 0)
    }
    let mut args = query.split('&').filter(|part| !part.is_empty());
    if args.next() != Some(name) {
        return false;
    }
    let Some((key, value)) = args.next().and_then(|pair| pair.split_once('=')) else {
        return false;
    };
    if (key, value) == ("fser", "1") {
        return args
            .next()
            .and_then(|p| p.strip_prefix("numdoc="))
            .is_some_and(valid_number)
            && args.next().is_none();
    }
    // A menu link may preselect the date-range radio button, without
    // supplying dates or requesting rows. Reject arbitrary extra parameters.
    let is_date_range = |s: &str| {
        s.strip_prefix('a')
            .and_then(|s| s.strip_suffix("ch=3"))
            .and_then(|s| s.split_once("attr"))
            .is_some_and(|(area, field)| valid_number(area) && valid_number(field))
    };
    if let Some(arg) = args.next() {
        if args.next().is_some() || !(arg == "viewtoolbar=1" || is_date_range(arg)) {
            return false;
        }
    }
    match key {
        "reestroid" => valid_number(value),
        "reestrname" => percent_decode(value)
            .is_ok_and(|s| !s.trim_matches([' ', '+']).is_empty() && !s.contains(['&', '=', ';'])),
        _ => false,
    }
}
fn registry_detail(query: &str) -> bool {
    let mut parts = query.split('&');
    let Some((name, mode)) = parts.next().zip(parts.next()) else {
        return false;
    };
    let fields: &[&str] = match (name, mode) {
        ("jointdefer", "mode=1" | "switch_pm=2") => &[
            "mkfdate", "datetag", "a31ch", "a31d_1", "a31m_1", "a31y_1", "a31d_2", "a31m_2",
            "a31y_2",
        ],
        ("receivord", "mode=2") => &[
            "nm_kind",
            "a7824_7",
            "a7824_8ch",
            "a7824_8d_1",
            "a7824_8m_1",
            "a7824_8y_1",
            "a7824_8d_2",
            "a7824_8m_2",
            "a7824_8y_2",
        ],
        ("WorkloadOfJudges", "mode=2") => &["oidjud", "s_date", "s_oid_docs"],
        _ => return false,
    };
    let mut seen = 0u32;
    for p in parts.filter(|s| !s.is_empty()) {
        let Some((key, _)) = p.split_once('=') else {
            return false;
        };
        let Some(bit) = fields.iter().position(|s| *s == key) else {
            return false;
        };
        if seen & (1 << bit) != 0 {
            return false;
        }
        seen |= 1 << bit;
    }
    seen != 0
}
fn lane(target: &str, request: &RequestContext) -> Lane {
    let method = request.method.as_str();
    let has_body = !request.body.is_empty() || !request.form.is_empty();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let Ok(path) = percent_decode(path) else {
        return Lane::Owner;
    };
    if path != "/20a" && !path.starts_with("/20a/") {
        return Lane::Owner;
    }
    // Use the same path-before-query selector as the execution router.
    let dir = VirtualDir {
        path: "/20a".into(),
        ..Default::default()
    };
    let Ok(name) = object_name(&path, query, &dir) else {
        return Lane::Owner;
    };
    if name.eq_ignore_ascii_case("senddocs") {
        let mut mode=String::new();
        for part in query.split('&') { if let Some((key,value))=part.split_once('=') {
            if key.eq_ignore_ascii_case("mode") {let Ok(value)=percent_decode(value) else{return Lane::Owner;};mode=value;}
        }}
        for (key,value) in &request.form {if key.eq_ignore_ascii_case("mode"){mode=value.clone();}}
        return if method=="POST" && matches!(mode.as_str(),"1"|"4"|"5"|"14"|"15") {Lane::Heavy}
            else if method=="GET" && !has_body && matches!(mode.as_str(),""|"0"|"3"|"8"|"9") {Lane::Interface}
            else {Lane::Owner};
    }
    if name == "mgmt" {
        let mut mode = String::new();
        let mut operation = String::new();
        for part in query.split('&') {
            if let Some((key, value)) = part.split_once('=') {
                let (Ok(key), Ok(value)) = (percent_decode(key), percent_decode(&value.replace('+', " "))) else {
                    return Lane::Owner;
                };
                match key.as_str() { "mode" => mode = value, "opid" => operation = value, _ => {} }
            }
        }
        for (key, value) in &request.form {
            match key.as_str() { "mode" => mode = value.clone(), "opid" => operation = value.clone(), _ => {} }
        }
        // The native user synchronizer shares UserBase with /99 and /users.
        // Keep it on their owner; database scans/conversions use heavy workers.
        return if operation.eq_ignore_ascii_case("{0de4c922-06f5-4504-beb8-24e4703e8a89}") {
            Lane::Owner
        } else if method == "GET" && !has_body && matches!(mode.as_str(), "" | "0") {
            Lane::Interface
        } else { Lane::Heavy };
    }
    if name.eq_ignore_ascii_case("regletters") {
        // Only the read-only complete range list can leave the owner. The
        // form and mutation modes share its native background-job queue.
        let mut mode = String::new();
        for part in query.split('&') {
            if let Some((key, value)) = part.split_once('=') {
                let (Ok(key), Ok(value)) = (percent_decode(key), percent_decode(&value.replace('+', " "))) else {
                    return Lane::Owner;
                };
                if key.eq_ignore_ascii_case("mode") { mode = value; }
            }
        }
        for (key, value) in &request.form {
            if key.eq_ignore_ascii_case("mode") { mode = value.clone(); }
        }
        return if matches!(method, "GET" | "POST") && mode == "1"
            && request.uploads.is_empty() && (request.body.is_empty() || !request.form.is_empty()) {
            Lane::Heavy
        } else { Lane::Owner };
    }
    if name == "anshlag" {
        return if notice_calculation(query, request) {
            Lane::Heavy
        } else {
            Lane::Owner
        };
    }
    // The bare catalogue only renders the statistics menu. The same script
    // calculates reports when supplied query/form parameters, even on GET.
    if name == "statistica1"
        && method == "GET"
        && !has_body
        && !query.split('&').any(|part| part.contains('='))
    {
        return Lane::Interface;
    }
    // Only routes whose request-local state has been verified are replicated.
    // Job queues, custom scripts and the complete Word protocol keep one owner.
    // User administration (/99 and /users) also stays on that owner: duplicate
    // checks and the following DB4 writes must not interleave across workers.
    if matches!(name.as_str(), "pfind" | "find" | "freetext") {
        return Lane::Search;
    }
    // These older registry forms do their own SQL instead of calling
    // convertToExcel. Mode 1 reads the table. Some forms run the same SQL
    // again for their Word download (mode 2). Keep custom modes, ambiguous
    // input and uploads with the original owner.
    let bare = query.trim_end_matches('&') == name;
    let legacy_registry = bare
        && matches!(
            name.as_str(),
            "incomingdocs"
                | "incomingdocs1"
                | "particular_reg"
                | "casebyxreg"
                | "passmailinfo"
                | "defer"
                | "postpone"
                | "jointdefer"
                | "WorkloadOfJudges"
                | "skoregistry"
                | "multiplesides"
                | "listactproc"
                | "inventory_bankresh"
                | "ordersOfBailiff"
                | "raspred_spb"
                | "complaintsWithoutAttachments"
                | "notExportedObjectsToBras"
                | "reportLongExtract"
                | "receivord"
        );
    // These forms use mode 0 for both the filter and its result. In the
    // bankruptcy register a non-empty save field changes shared defaults.
    let combined_registry = bare
        && matches!(
            name.as_str(),
            "newtrial" | "cassationreg" | "reestr_bankrot"
        );
    if (legacy_registry || combined_registry) && method == "POST" && request.uploads.is_empty() {
        let mut modes = request
            .form
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("mode"));
        let read = modes.next().is_some_and(|(k, v)| {
            if k != "mode" {
                return false;
            }
            if combined_registry {
                return v == "0"
                    && request.form.iter().any(|(key, val)| {
                        if name == "reestr_bankrot" {
                            key == "my_tag" && val == "8"
                        } else {
                            key == "a6ch" && !val.is_empty()
                        }
                    });
            }
            v == "1"
                || v == "2"
                    && matches!(
                        name.as_str(),
                        "incomingdocs1" | "defer" | "postpone" | "receivord"
                    )
                || name == "jointdefer"
                    && v.is_empty()
                    && request
                        .form
                        .iter()
                        .filter(|(k, _)| k.eq_ignore_ascii_case("switch_pm"))
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .eq([("switch_pm", "1")])
                || name == "WorkloadOfJudges" && matches!(v.as_str(), "3" | "4")
        });
        if read
            && modes.next().is_none()
            && !request
                .form
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("save") && !v.is_empty())
        {
            return Lane::Heavy;
        }
    }
    // Follow-up links can rerun the report, even though the browser uses
    // GET. Route only known query shapes. Keep other operations on the owner.
    if method == "GET" && !has_body && request.uploads.is_empty() && registry_detail(query) {
        return Lane::Heavy;
    }
    // Document frames and filter forms should open even if all report
    // workers are busy. Neither should occupy the Word owner.
    if method == "GET" && !has_body && request.uploads.is_empty()
        && (name.eq_ignore_ascii_case("bar") || name.eq_ignore_ascii_case("holder")
            || name == "calendar" || legacy_registry || combined_registry
            || bare && matches!(name.as_str(),
                "busy_judges" | "reportForPostServices" | "ReportForPostServices")
            || (matches!(name.as_str(), "styles.css" | "mp_css")
                && (query.is_empty() || query.trim_end_matches('&') == name))
            || (name == "gen_reestrz"
                && (bare
                    || matches!(
                        query.trim_end_matches('&'),
                        "gen_reestrz&mode=1" | "gen_reestrz&mode=2"
                    )))
            || (matches!(name.as_str(), "convertToExcel" | "converttoexcel")
                && registry_ui_read(query, &name)))
    {
        return Lane::IndependentUi;
    }
    if matches!(
        name.as_str(),
        "DeleteObject"
            // Exact report entry points from the judicial-statistics catalogue.
            // statcard* editors may create/save DB4 records and keep the owner.
            | "statistica1"
            | "StatOtchet1"
            | "StatOtchet111"
            | "StatOtchet221"
            | "StatOtchetBankr"
            | "StatOtchetBankr11"
            | "StatOtchetBankr16"
            | "StatOtchetBankr22"
            | "StatOtchet191"
            | "statNoReglament"
            | "statNoReglament2"
            | "statNoReglament24"
            | "checkStatCard2"
            | "checkStatCard3"
            | "statReportCard"
            | "stat3"
            | "dateandjudgeanshlag"
            // Judge/assistant workload and hearing timetable: request-local
            // SQL calculations, including the automatic combined view.
            | "busy_judges"
            | "reportForPostServices"
            | "ReportForPostServices"
            | "convertToExcel"
            | "converttoexcel"
    ) {
        Lane::Heavy
    } else if method == "GET"
        && (matches!(
            name.as_str(),
            "default"
                | "d"
                | "hdoc"
                | "doc"
                | "Word"
                | "word"
                | "ispravlenieForm"
                | "classifforispr"
                | "gen_anshlag"
        ) || name.starts_with("css/")
            || name.starts_with("images/")
            || name.starts_with("word/"))
    {
        Lane::Interface
    } else {
        Lane::Owner
    }
}
impl Dispatcher {
    async fn submit(
        &self,
        id: u64,
        request: RequestContext,
        authorization: Option<String>,
        reply: tokio::sync::oneshot::Sender<Response>,
        control: Arc<crate::execution::Control>,
    ) -> Result<(), ()> {
        let count = self.workers.len();
        let decoded =
            percent_decode(request.target.split('?').next().unwrap_or("")).unwrap_or_default();
        let query = request
            .target
            .split_once('?')
            .map(|(_, q)| format!("?{q}"))
            .unwrap_or_default();
        let route = self.ais_paths.iter().find_map(|path| {
            let tail = decoded.strip_prefix(path)?;
            (tail.is_empty() || tail.starts_with('/')).then(|| format!("/20a{tail}{query}"))
        });
        let lane = route.map(|r| lane(&r, &request)).unwrap_or_else(|| {
            self.word_dirs.iter().find_map(|dir| {
                let tail = decoded.strip_prefix(dir.path.trim_end_matches('/'))?;
                if !tail.is_empty() && !tail.starts_with('/') { return None; }
                let q = request.target.split_once('?').map_or("", |(_, q)| q);
                let name = object_name(&decoded, q, dir).ok()?;
                // Keep getdoc (which can create a case code), mutations
                // and unknown extensions on the owner.
                if request.method != "GET" || !request.body.is_empty() || !request.uploads.is_empty() {
                    return Some(Lane::Owner);
                }
                // Word uses mixed case (notably testConnection). Only the
                // scheduler folds it; KS receives the original request.
                Some(match name.to_ascii_lowercase().as_str() {
                    "getfile" | "getblank" | "testconnection" => Lane::Interface,
                    // hrlist's cash branch invokes FindOrCreateHashObject:
                    // this host runs the factory in the request, without
                    // publishing a user-dependent list to another session.
                    "getdelo" | "getlistattr" | "hrlist" => Lane::Search,
                    _ => Lane::Owner,
                })
            }).unwrap_or(Lane::Owner)
        });
        if let Some((monitor, id)) = &request.monitor {
            monitor.group(*id, lane.label());
        }
        // A full heavy queue must not consume the last admission slot for the
        // UI or Word. These reserves do not admit heavy requests.
        let reserve = match (&lane, count) {
            (Lane::Interface | Lane::IndependentUi, n) if n >= 3 => Some(&self.interface_reserve),
            (Lane::Owner | Lane::Interface, n) if n >= 2 => Some(&self.owner_reserve),
            _ => None,
        };
        let queued = admission::acquire(&self.queue, reserve).await.map_err(|_| ())?;
        let index = match lane {
            Lane::Owner => 0,
            // With two workers there is no dedicated UI queue.
            Lane::IndependentUi if count == 2 => self.layout.bulk,
            Lane::Interface | Lane::IndependentUi => self.layout.interface(),
            Lane::Search => self.layout.search,
            Lane::Heavy => self.layout.bulk,
        };
        let worker = &self.workers[index];
        let slot = worker.sender.reserve().await.map_err(|_| ())?;
        if let Some((monitor, id)) = &request.monitor {
            monitor.state(*id, crate::monitor::State::Queued);
        }
        slot.send(RequestJob {
                id,
                request,
                authorization,
                reply,
                control,
                queued: Some(queued),
                background: None,
            });
        Ok(())
    }
}
pub fn dispatch_http(
    engine: &Arc<Db4Engine>,
    sessions: &mut vm::Sessions,
    mut request: RequestContext,
    authorization: Option<&str>,
) -> Response {
    let frame_shell = {
        let raw_path = request.target.split('?').next().unwrap_or("");
        let raw_query = request.target.split_once('?').map_or("", |(_, q)| q);
        let first = raw_query.split('&').find(|part| !part.is_empty()).unwrap_or("");
        let first_name = first.split('=').next().unwrap_or("");
        let has_nd = raw_query.split('&').any(|part| {
            part.split_once('=')
                .map(|(key, _)| key.eq_ignore_ascii_case("nd"))
                .unwrap_or(false)
        });
        raw_path.trim_end_matches('/').eq_ignore_ascii_case("/20a")
            && matches!(first_name.to_ascii_lowercase().as_str(), "d" | "hdoc" | "doc")
            && !has_nd
    };
    request.target = normalize_document_frame_target(&request.target);
    let path = request.target.split('?').next().unwrap_or("");
    let path = match percent_decode(path) {
        Ok(p) => p,
        Err(e) => return message("400 Bad Request", e),
    };
    let Some(dir) = engine.resolve_virtual_dir(&path) else {
        return message("404 Not Found", "Virtual directory not found");
    };
    match crate::auth::check(engine, dir, authorization) {
        Ok(crate::auth::Access::Anonymous) => {}
        Ok(crate::auth::Access::Authenticated(user)) => request.user = Some(user),
        Ok(crate::auth::Access::Denied) => {
            let mut response = message("401 Unauthorized", "Authorization required");
            response
                .headers
                .push(("WWW-Authenticate".into(), "BASIC realm=\"KODEKS\"".into()));
            return response;
        }
        Err(e) => return message("501 Not Implemented", e),
    }
    request.authorization = authorization.map(str::to_owned);
    // The legacy document entry points open an empty frame shell when no
    // document number is supplied.  Running the KS page with nd=0 instead
    // causes MakeDoc to reject the request as a missing document.
    if frame_shell {
        return empty_document_shell();
    }
    if matches!(path.trim_end_matches('/'), "/20a")
        && request
            .target
            .split_once('?')
            .is_some_and(|(_, q)| q == "saveRegistrationNumbers")
    {
        return registration::save(engine, &request, authorization);
    }
    if let (Some((monitor, id)), Some(user)) = (&request.monitor, &request.user) {
        monitor.user(*id, &user.login);
    }
    // The Word signing script requires a persisted document. Reject a
    // missing identity before running any of its side effects.
    if dir.mapped_to.eq_ignore_ascii_case("spdas.dbs") && request.method == "GET" {
        let query = request.target.split_once('?').map_or("", |(_, q)| q);
        if object_name(&path, query, dir).is_ok_and(|s| s.eq_ignore_ascii_case("signdoc")) {
            let mut ids = query.split('&').filter_map(|pair| {
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                percent_decode(k).ok()?.eq_ignore_ascii_case("numdoc").then_some(v)
            });
            let id = ids.next().and_then(|v| percent_decode(v).ok())
                .and_then(|v| v.parse::<u32>().ok());
            if id.unwrap_or(0) == 0 || ids.next().is_some() {
                return message("400 Bad Request", "signdoc: select a saved document (numdoc) before signing");
            }
        }
    }
    let mut metadata = None;
    let sessions = std::cell::RefCell::new(sessions);
    let mut response = route_inner(
        engine,
        &request.target,
        &mut |dir, record, name| {
            let (body, code, headers) = sessions.borrow_mut().execute_request(
                engine.clone(),
                dir,
                record,
                name,
                &request,
            )?;
            metadata = Some((code, headers));
            Ok(body)
        },
        Some(&mut |dir, oid| sessions.borrow_mut().read_record(engine.clone(), dir, oid)),
        Some(&mut |dir, name| sessions.borrow_mut().read_named(engine.clone(), dir, name)),
    )
    .unwrap_or_else(|e| {
        if crate::execution::cancelled() {
            message("499 Client Closed Request", "Клиент отключился")
        } else {
            message("422 Unprocessable Content", e)
        }
    });
    if response.status == "200 OK" {
        if let Some((code, headers)) = metadata {
            // The KS runtime has already decided whether streaming started
            // or a successful request produced no content. Never leave bytes
            // of a bodyless response on a persistent HTTP connection.
            if matches!(code, 204 | 205 | 304) {
                response.body.clear();
            }
            response.status = match code {
                200 => "200 OK",
                201 => "201 Created",
                202 => "202 Accepted",
                203 => "203 Non-Authoritative Information",
                204 => "204 No Content",
                205 => "205 Reset Content",
                206 => "206 Partial Content",
                300 => "300 Multiple Choices",
                301 => "301 Moved Permanently",
                302 => "302 Found",
                303 => "303 See Other",
                304 => "304 Not Modified",
                305 => "305 Use Proxy",
                306 => "306 Unused",
                307 => "307 Temporary Redirect",
                308 => "308 Permanent Redirect",
                400 => "400 Bad Request",
                401 => "401 Unauthorized",
                402 => "402 Payment Required",
                403 => "403 Forbidden",
                404 => "404 Not Found",
                405 => "405 Method Not Allowed",
                406 => "406 Not Acceptable",
                407 => "407 Proxy Authentication Required",
                408 => "408 Request Timeout",
                409 => "409 Conflict",
                410 => "410 Gone",
                411 => "411 Length Required",
                412 => "412 Precondition Failed",
                413 => "413 Content Too Large",
                414 => "414 URI Too Long",
                415 => "415 Unsupported Media Type",
                416 => "416 Range Not Satisfiable",
                417 => "417 Expectation Failed",
                418 => "418 I'm a teapot",
                499 => "499 Client Closed Request",
                422 => "422 Unprocessable Content",
                429 => "429 Too Many Requests",
                500 => "500 Internal Server Error",
                501 => "501 Not Implemented",
                502 => "502 Bad Gateway",
                503 => "503 Service Unavailable",
                504 => "504 Gateway Timeout",
                505 => "505 HTTP Version Not Supported",
                506 => "506 Variant Also Negotiates",
                _ => {
                    return message(
                        "501 Not Implemented",
                        format!("KS HTTP status {code} is not implemented"),
                    )
                }
            };
            response.headers = headers;
        }
    }
    response
}
fn dispatch(engine: &Arc<Db4Engine>, sessions: &mut vm::Sessions, target: &str) -> Response {
    let mut status = 200;
    let response = route_inner(
        engine,
        target,
        &mut |dir, record, name| {
            let (code, body) = sessions.execute_scheduled(engine.clone(), dir, record, name, target)?;
            status = code;
            Ok(body)
        },
        None,
        None,
    )
    .unwrap_or_else(|e| message("422 Unprocessable Content", e));
    match status {
        200 => response,
        401 => message("401 Unauthorized", "Timer access denied"),
        403 => message("403 Forbidden", "Timer access denied"),
        code => message("422 Unprocessable Content", format!("CheckUser stopped timer with status {code}")),
    }
}
fn exchange_startup_needed(dir: &crate::db::VirtualDir) -> bool {
    dir.path.trim_end_matches('/') == "/20a"
        && ["SendDocsAutoStart", "SendDocsAutoGetStart"].iter().any(|name| {
            matches!(dir.properties.get(*name), Some(crate::db::ConfigValue::Text(time))
                if matches!(crate::ks::scheduler::parse_time(time), Some(crate::ks::scheduler::When::Daily(_))))
        })
}
fn finish_scheduled(monitor: &crate::monitor::Monitor, id: u64, r: &Response) {
    monitor.finish(id, r.status, if r.status.starts_with('2') {
        crate::monitor::State::Done
    } else {
        crate::monitor::State::Error
    });
    if !r.status.starts_with('2') {
        crate::runtime_logs::error("At exchange", &format!("{}: {}", r.status, String::from_utf8_lossy(&r.body)));
    }
}
fn start_dispatcher(
    engine: Arc<Db4Engine>,
    monitor: Arc<crate::monitor::Monitor>,
    settings: &crate::settings::Settings,
    worker_count: usize,
) -> std::io::Result<(Arc<Dispatcher>, Vec<std::thread::JoinHandle<()>>)> {
    let mut threads = Vec::with_capacity(worker_count);
    let (warm_tx, warm_rx) = tokio::sync::mpsc::channel(32);
    let mut warm_rx = Some(warm_rx);
    let timers = crate::ks::scheduler::HttpTimers::default();
    let mut shared_catalogs = vm::SharedCatalogs::default();
    shared_catalogs.http_timers = Some(timers.clone());
    let layout = crate::pool_layout::Layout::new(worker_count, settings.interface_workers)
        .map_err(std::io::Error::other)?;
    let (workers, inboxes) = worker_channels(layout, settings.queue + 1);
    let queue = Arc::new(tokio::sync::Semaphore::new(settings.queue));
    let interface = (worker_count >= 3).then(|| inboxes[layout.interface()].clone());
    let search = (worker_count >= 4).then(|| inboxes[layout.search].clone());
    let interface_busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let search_busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for (index, rx) in inboxes.into_iter().enumerate() {
        let heavy_sender = workers[layout.bulk].sender.clone();
        let queue = queue.clone();
        let interface = if layout.helps_interface(index) { interface.clone() } else { None };
        let search = if index >= layout.bulk && worker_count >= 4 { search.clone() } else { None };
        let interface_busy = interface_busy.clone();
        let search_busy = search_busy.clone();
        let engine = Arc::new(engine.for_worker());
        let monitor = monitor.clone();
        let owner = if index == 0 {
            None
        } else {
            Some(warm_tx.clone())
        };
        let mut warming = if index == 0 { warm_rx.take() } else { None };
        let shared_catalogs = shared_catalogs.clone();
        let worker = std::thread::Builder::new();
        // In unoptimized builds the KS expression dispatcher has large native
        // frames, including the catalog's authentication call chain.
        #[cfg(debug_assertions)]
        let worker = worker.stack_size(32 * 1024 * 1024);
        let worker = worker
            .name(format!("ks-runtime-{}", index + 1))
            .spawn(move || {
                // Rc-based KS values stay on this thread. Startup objects,
                // closures, signals and timers use synchronized shared state.
                let mut sessions = match owner {
                    Some(owner) => vm::Sessions::replica(owner, shared_catalogs),
                    None => vm::Sessions::with_catalogs(shared_catalogs),
                };
                // A saved daily exchange must run after restart even when no
                // browser has opened /20a yet. Only the owner starts At jobs.
                if index == 0 && !shutdown::requested() {
                    for dir in engine.virtual_dirs.iter().filter(|d| exchange_startup_needed(d)) {
                        if let Err(e) = sessions.warm(engine.clone(), dir) {
                            crate::runtime_logs::error("KS scheduled exchange startup", &e.0);
                        }
                    }
                }
                let mut tick = std::time::Instant::now();
                let mut exchanges = scheduled_exchange::Pending::default();
                loop {
                    if let Some(warming) = warming.as_mut() {
                        while let Ok(request) = warming.try_recv() {
                            let result = sessions.warm_shared(engine.clone(), &request.dir);
                            if let Err(e) = &result {
                                crate::runtime_logs::error("KS owner startup", e);
                            }
                            let _ = request.reply.send(result);
                        }
                    }
                    // Drop the inbox lock before any KS/DB execution, waiting,
                    // cancellation or sleep. Runtime state stays on its thread.
                    // Let an idle dedicated UI worker take its own next request.
                    // Otherwise a cold helper can turn a fast page into startup.
                    let help = interface
                        .as_ref()
                        .filter(|_| interface_busy.load(std::sync::atomic::Ordering::Acquire) >= layout.interfaces);
                    let search_help = search.as_ref()
                        .filter(|_| search_busy.load(std::sync::atomic::Ordering::Acquire) > 0);
                    let next = next_job(&rx, search_help, help);
                    match next {
                        Ok(RequestJob {
                            id,
                            request,
                            authorization,
                            reply,
                            control,
                            queued,
                            background,
                        }) => {
                            let _busy = layout.is_interface(index)
                                .then(|| InterfaceBusy::enter(&interface_busy));
                            let _search_busy = (index == layout.search && worker_count >= 4)
                                .then(|| InterfaceBusy::enter(&search_busy));
                            drop(queued);
                            let _scope = crate::execution::Scope::enter(control.clone());
                            if let Some(job) = &background {
                                if !job.start() {
                                    monitor.finish(id, "расписание изменено до исполнения", crate::monitor::State::Cancelled);
                                    continue;
                                }
                            }
                            if (background.is_none() && reply.is_closed()) || control.cancelled() {
                                monitor.finish(
                                    id,
                                    "клиент отключён до исполнения",
                                    crate::monitor::State::Cancelled,
                                );
                                continue;
                            }
                            monitor.executor(id, index + 1);
                            monitor.state(id, crate::monitor::State::Running);
                            let r = if background.is_some() {
                                dispatch(&engine, &mut sessions, &request.target)
                            } else { dispatch_http(
                                &engine,
                                &mut sessions,
                                request,
                                authorization.as_deref(),
                            ) };
                            monitor.response_error(id, &r);
                            if background.is_some() {
                                finish_scheduled(&monitor, id, &r);
                                continue;
                            }
                            if control.cancelled() {
                                monitor.finish(
                                    id,
                                    &format!(
                                        "отменено; завершённых записей DB4: {}",
                                        control.commits()
                                    ),
                                    crate::monitor::State::Cancelled,
                                );
                                continue;
                            }
                            let status = r.status;
                            monitor.state(id, crate::monitor::State::Writing);
                            if reply.send(r).is_err() {
                                monitor.finish(
                                    id,
                                    status,
                                    if status.starts_with('2') {
                                        crate::monitor::State::Done
                                    } else {
                                        crate::monitor::State::Error
                                    },
                                );
                            }
                        }
                        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
                        Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                            if shutdown::idle_worker_can_exit(index) {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(10))
                        }
                    }
                    // One owner drains the shared At timers. Heavy queue jobs
                    // execute elsewhere and can schedule their next invocation.
                    if index == 0 && !shutdown::requested()
                        && tick.elapsed() >= std::time::Duration::from_millis(100) {
                        match sessions.due() {
                            Ok(paths) => {
                                for path in paths {
                                    if shutdown::requested() { break; }
                                    if scheduled_exchange::accepts(&path) {
                                        exchanges.enqueue(path.clone(), sessions.daily_time(&path), &monitor);
                                        continue;
                                    }
                                    let id = monitor.start(&path, "At", true);
                                    monitor.executor(id, index + 1);
                                    monitor.state(id, crate::monitor::State::Running);
                                    let r = dispatch(&engine, &mut sessions, &path);
                                    monitor.response_error(id, &r);
                                    monitor.finish(
                                        id,
                                        r.status,
                                        if r.status.starts_with('2') {
                                            crate::monitor::State::Done
                                        } else {
                                            crate::monitor::State::Error
                                        },
                                    );
                                    if r.status != "200 OK" {
                                        crate::runtime_logs::error("At", &format!(
                                            "At {path}: {}: {}",
                                            r.status,
                                            String::from_utf8_lossy(&r.body)
                                        ));
                                    }
                                }
                            }
                            Err(e) => crate::runtime_logs::error("At clock", &e),
                        }
                        if !shutdown::requested() {
                            exchanges.flush(&heavy_sender, &queue, &monitor, |path| sessions.daily_time(path));
                        }
                        monitor.schedules(sessions.scheduled());
                        tick = std::time::Instant::now();
                    }
                }
            })?;
        threads.push(worker);
    }
    // A request can post At and wait before it returns, even with a single
    // HTTP worker. Do not compete for its admission permit or its inbox.
    // Daily and non-HTTP timers still use the owner and heavy pool.
    let at_engine = Arc::new(engine.for_worker());
    let at_monitor = monitor.clone();
    let worker = std::thread::Builder::new().name("ks-at".into());
    #[cfg(debug_assertions)]
    let worker = worker.stack_size(32 * 1024 * 1024);
    threads.push(worker.spawn(move || {
        let mut sessions = vm::Sessions::replica(warm_tx, shared_catalogs);
        while let Some(path) = timers.next() {
            let id = at_monitor.start(&path, "At", true);
            at_monitor.group(id, "At");
            at_monitor.state(id, crate::monitor::State::Running);
            let _scope = crate::execution::Scope::enter(Arc::new(Default::default()));
            let response = dispatch(&at_engine, &mut sessions, &path);
            at_monitor.response_error(id, &response);
            finish_scheduled(&at_monitor, id, &response);
        }
    })?);
    Ok((Arc::new(Dispatcher {
        layout,
        workers,
        queue,
        ais_paths: engine
            .virtual_dirs
            .iter()
            .filter(|d| d.mapped_to.eq_ignore_ascii_case("spb.dbs"))
            .map(|d| d.path.trim_end_matches('/').to_string())
            .collect(),
        word_dirs: engine.virtual_dirs.iter()
            .filter(|d| d.mapped_to.eq_ignore_ascii_case("spdas.dbs"))
            .cloned().collect(),
        owner_reserve: Arc::new(tokio::sync::Semaphore::new(1)),
        interface_reserve: Arc::new(tokio::sync::Semaphore::new(1)),
        static_cache: Arc::new(static_cache::Cache::default()),
        static_checks: Arc::new(tokio::sync::Semaphore::new(4)),
    }), threads))
}
pub async fn run_server(engine: Arc<Db4Engine>, port: u16) -> std::io::Result<()> {
    if shutdown::requested() { return Ok(()); }
    let settings = Arc::new(crate::settings::Store::load()?);
    crate::ks_policy::initialize(settings.active.ks_execution)?;
    settings.active.sql_semantics.initialize()?;
    crate::settings::initialize_jit(settings.active.ks_jit)?;
    crate::settings::initialize_browser(settings.active.browser_controls)?;
    crate::runtime_logs::start_rotation(settings.active.log_retention_days)?;
    let host=settings.host.value.as_str();
    let listener = TcpListener::bind((host, port)).await?;
    let port = listener.local_addr()?.port();
    crate::listen_config::bound(listener.local_addr()?);
    eprintln!("codex-AIs HTTP server: http://{host}:{port}; KS compatibility runtime");
    eprintln!("HTTP interfaces: {} ({}); local browser: http://localhost:{port}/20a/",host,settings.host.source);
    let connections = Arc::new(tokio::sync::Semaphore::new(settings.active.connections));
    let sockets = Arc::new(tokio::sync::Semaphore::new(settings.active.socket_limit()));
    eprintln!("KS pool: {}", settings.worker_selection.explanation);
    eprintln!("KS execution: {} ({})", settings.active.ks_execution.text(), settings.active.ks_execution.title());
    let monitor = Arc::new(crate::monitor::Monitor::new(
        settings.active.clone(),
        settings.worker_selection.clone(),
    ));
    monitor.start_resources();
    monitor.bind_http_admission(connections.clone());
    let status_checks = Arc::new(tokio::sync::Semaphore::new(4));
    let (dispatcher, mut threads) = start_dispatcher(
        engine.clone(),
        monitor.clone(),
        &settings.active,
        settings.worker_selection.workers,
    )?;
    monitor.bind_admission([
        dispatcher.queue.clone(),
        dispatcher.owner_reserve.clone(),
        dispatcher.interface_reserve.clone(),
    ]);
    let (closing, _) = tokio::sync::watch::channel(false);
    let signal = shutdown::signal();
    tokio::pin!(signal);
    let result = loop {
        // Headers have their own bounded window. /admin?status is recognized
        // before waiting for an ordinary HTTP slot, even if KS admission is full.
        let accepted = tokio::select! {
            biased;
            _ = &mut signal => break Ok(()),
            accepted = async {
                let permit = sockets.clone().acquire_owned().await.map_err(std::io::Error::other)?;
                let (stream, peer) = listener.accept().await?;
                Ok::<_, std::io::Error>((permit, stream, peer))
            } => accepted,
        };
        let (permit, stream, peer) = match accepted {
            Ok(_) if shutdown::requested() => break Ok(()),
            Ok(socket) => socket,
            Err(error) => break Err(error),
        };
        let stop = closing.subscribe();
        monitor.connected();
        let monitor = monitor.clone();
        let status_checks = status_checks.clone();
        let settings = settings.clone();
        let e = engine.clone();
        let dispatcher = dispatcher.clone();
        let connections = connections.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _guard = crate::monitor::ConnectionGuard {
                monitor: monitor.clone(),
            };
            if let Err(err) = connection(
                stream,
                e,
                dispatcher,
                monitor.clone(),
                peer.to_string(),
                status_checks,
                settings,
                connections,
                stop,
            )
            .await
            {
                crate::runtime_logs::error("HTTP connection", &format!("client={peer}: {err}"));
            }
        });
    };
    shutdown::request();
    drop(listener);
    closing.send_replace(true);
    // Closing a console can detach stderr. Never panic on a failed status write.
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "Stopping: waiting for active HTTP requests and KS/DB jobs.");
    // Each connection holds a socket permit through its final response.
    let _all = sockets.acquire_many(settings.active.socket_limit() as u32).await;
    shutdown::http_drained();
    // The timer queue has an internal sender, so dropping Dispatcher alone
    // cannot wake every worker. Finish the owner after all replicas.
    let joined = tokio::task::spawn_blocking(move || {
        let mut failed = false;
        while let Some(worker) = threads.pop() {
            if threads.is_empty() { shutdown::replicas_done(); }
            failed |= worker.join().is_err();
        }
        if !failed {
            crate::db::writer::cleanup_volume_locks();
        }
        failed
    }).await.map_err(std::io::Error::other)?;
    if joined { return Err(std::io::Error::other("KS/DB worker failed")); }
    let _ = writeln!(std::io::stderr(), "Stopped: HTTP and KS/DB jobs finished.");
    result
}
async fn connection(
    mut stream: TcpStream,
    engine: Arc<Db4Engine>,
    dispatcher: Arc<Dispatcher>,
    monitor: Arc<crate::monitor::Monitor>,
    peer: String,
    status_checks: Arc<tokio::sync::Semaphore>,
    settings: Arc<crate::settings::Store>,
    connections: Arc<tokio::sync::Semaphore>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()> {
    let mut pending = Vec::new();
    let mut active_connection = None;
    for sequence in 0..1000 {
        if shutdown::requested() { return Ok(()); }
        // Idle keep-alive sockets do not occupy a KS executor or an active request.
        if pending.is_empty() {
            let mut buffer = [0u8; 2048];
            let seconds = if sequence == 0 {
                settings.active.header_seconds
            } else {
                settings.active.keep_alive_seconds
            };
            let read = tokio::select! {
                _ = stop.changed() => return Ok(()),
                read = tokio::time::timeout(
                    std::time::Duration::from_secs(seconds), stream.read(&mut buffer)
                ) => read,
            };
            match read {
                Ok(Ok(0)) | Err(_) => return Ok(()),
                Ok(Err(e)) if client_disconnect_error(&e) => return Ok(()),
                Ok(Err(e)) => return Err(e),
                Ok(Ok(n)) => pending.extend_from_slice(&buffer[..n]),
            }
        }
        if shutdown::requested() { return Ok(()); }
        let id = monitor.start("", &peer, false);
        let control = Arc::new(crate::execution::Control::default());
        let _guard = crate::monitor::RequestGuard {
            monitor: monitor.clone(),
            id,
            control: control.clone(),
        };
        match connection_request(
            &mut stream,
            &mut pending,
            &engine,
            &dispatcher,
            &monitor,
            id,
            &status_checks,
            &settings,
            control.clone(),
            // At the connection limit finish this response with Connection:
            // close, so active keep-alive clients cannot monopolize all slots.
            sequence < 999 && connections.available_permits() > 0,
            &connections,
            &mut active_connection,
            &mut stop,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if control.cancelled() || client_disconnect_error(&e) => {
                return Ok(());
            }
            Err(e) => {
                monitor.response_error(id, &message("500 Internal Server Error", format!("HTTP transport: {e}")));
                monitor.finish(id, "ошибка передачи HTTP", crate::monitor::State::Error);
                return Err(e);
            }
        }
    }
    Ok(())
}
fn client_disconnect_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::NotConnected
    ) || error.raw_os_error() == Some(10054)
}

#[cfg(test)]
mod connection_error_tests {
    use super::client_disconnect_error;
    use std::io;

    #[test]
    fn recognises_client_side_transport_closures() {
        for kind in [
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::NotConnected,
        ] {
            assert!(client_disconnect_error(&io::Error::from(kind)));
        }
        assert!(!client_disconnect_error(&io::Error::from(io::ErrorKind::TimedOut)));
    }

    #[test]
    fn preserves_real_read_errors() {
        assert!(!client_disconnect_error(&io::Error::new(
            io::ErrorKind::Other,
            "disk or socket failure",
        )));
    }

    #[test]
    fn recognises_windows_reset_code_without_windows_build() {
        assert!(client_disconnect_error(&io::Error::from_raw_os_error(10054)));
    }
}
async fn admission_disconnected(stream: &TcpStream) {
    let mut byte = [0u8; 1];
    loop {
        match stream.ready(tokio::io::Interest::READABLE).await {
            Ok(ready) if !ready.is_read_closed() => {},
            _ => return,
        }
        match stream.peek(&mut byte).await {
            Ok(0) | Err(_) => return,
            // Do not consume or allocate a request body before HTTP admission.
            // Payload already in the socket must not cause a busy poll loop.
            Ok(_) => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
        }
    }
}
async fn disconnected(stream: &mut TcpStream, pending: &mut Vec<u8>) {
    let mut buffer = [0u8; 2048];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            // Preserve pipelined data and still detect a later FIN/RST. Bound
            // prefetch to the largest supported request body plus its headers.
            Ok(n) => {
                if pending.len() + n > 16 * 1024 * 1024 + 16384 {
                    return;
                }
                pending.extend_from_slice(&buffer[..n]);
            }
        }
    }
}
async fn connection_request(
    stream: &mut TcpStream,
    pending: &mut Vec<u8>,
    engine: &Arc<Db4Engine>,
    dispatcher: &Arc<Dispatcher>,
    monitor: &Arc<crate::monitor::Monitor>,
    id: u64,
    status_checks: &Arc<tokio::sync::Semaphore>,
    settings: &Arc<crate::settings::Store>,
    control: Arc<crate::execution::Control>,
    allow_keep_alive: bool,
    connections: &Arc<tokio::sync::Semaphore>,
    active_connection: &mut Option<tokio::sync::OwnedSemaphorePermit>,
    stop: &mut tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<bool> {
    let mut request = std::mem::take(pending);
    let mut keep_alive = false;
    let mut buffer = [0u8; 2048];
    let header_deadline = tokio::time::Instant::now()
        + std::time::Duration::from_secs(settings.active.header_seconds);
    let response = loop {
        if !request.windows(4).any(|s| s == b"\r\n\r\n") {
            if request.len() >= 16384 {
                break message(
                    "431 Request Header Fields Too Large",
                    "Request headers too large",
                );
            }
            let read = tokio::select! {
                _ = stop.changed() => return Ok(false),
                read = tokio::time::timeout_at(header_deadline, stream.read(&mut buffer)) => read,
            };
            let n = match read {
                Ok(v) => v?,
                Err(_) => break message("408 Request Timeout", "Request timeout"),
            };
            if n == 0 {
                return Ok(false);
            }
            request.extend_from_slice(&buffer[..n]);
        }
        if request.windows(4).any(|s| s == b"\r\n\r\n") {
            let line = request.split(|&b| b == b'\n').next().unwrap_or(&[]);
            let text = crate::http_form::uri_text(line);
            let parts: Vec<_> = text.split_ascii_whitespace().collect();
            if parts.len() != 3
                || !parts[1].starts_with('/')
                || !matches!(parts[2], "HTTP/1.0" | "HTTP/1.1")
            {
                break message("400 Bad Request", "Invalid request line");
            }
            let word_path = parts[1]
                .split('?')
                .next()
                .is_some_and(|p| p.trim_end_matches('/') == "/99");
            monitor.target(id, parts[1]);
            monitor.method(id, parts[0]);
            if !matches!(parts[0], "GET" | "POST") && !(parts[0] == "PUT" && word_path) {
                break message(
                    "405 Method Not Allowed",
                    "Use GET, POST, or PUT for the Word catalog",
                );
            }
            let mut context = RequestContext {
                target: parts[1].to_string(),
                client_ip: stream.peer_addr().ok().and_then(|addr| match addr.ip() {
                    std::net::IpAddr::V4(ip) => Some(ip),
                    std::net::IpAddr::V6(ip) => ip.to_ipv4_mapped(),
                }),
                monitor: Some((monitor.clone(), id)),
                method: parts[0].to_string(),
                protocol: parts[2].to_string(),
                ..Default::default()
            };
            let mut authorization = None;
            let method = parts[0].to_owned();
            let header_end = request.windows(4).position(|s| s == b"\r\n\r\n").unwrap() + 4;
            if header_end > 16384 {
                break message(
                    "431 Request Header Fields Too Large",
                    "Request headers too large",
                );
            }
            let mut content_length = 0usize;
            let mut content_type = String::new();
            let mut connection_tokens = String::new();
            let text = String::from_utf8_lossy(&request);
            let mut seen = std::collections::HashSet::new();
            let mut invalid = false;
            for line in text.split("\r\n").skip(1).take_while(|s| !s.is_empty()) {
                let Some((name, value)) = line.split_once(':') else {
                    invalid = true;
                    break;
                };
                let key = name.to_ascii_lowercase();
                if !seen.insert(key.clone()) {
                    invalid = true;
                    break;
                }
                let value = value.trim();
                // KS exposes only headers actually received. Do not accept two
                // spellings of the same field after converting '-' to '_'.
                if !matches!(key.as_str(), "authorization" | "proxy-authorization")
                    && !key.is_empty()
                    && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                {
                    context.script_headers.push((key.to_ascii_uppercase().replace('-', "_"), value.to_owned()));
                }
                match key.as_str() {
                    "connection" => connection_tokens = value.to_ascii_lowercase(),
                    "authorization" => authorization = Some(value.to_owned()),
                    "if-none-match" => context.if_none_match = value.into(),
                    "content-length" => match value.parse::<usize>() {
                        Ok(n)
                            if n <= if crate::http_form::upload_route(&context.target) {
                                crate::http_form::MAX_UPLOAD_BODY
                            } else if word_path {
                                16 * 1024 * 1024
                            } else {
                                1024 * 1024
                            } =>
                        {
                            content_length = n
                        }
                        _ => invalid = true,
                    },
                    "content-type" => content_type = value.into(),
                    "transfer-encoding" => invalid = true,
                    _ => {}
                }
            }
            if invalid {
                break message("400 Bad Request", "Invalid or duplicate request headers");
            }
            if method == "GET" && content_length > 0 {
                break message("400 Bad Request", "GET body is not supported");
            }
            let (p, q) = context.target.split_once('?').unwrap_or((&context.target, ""));
            let monitor_read = method == "GET" && matches!(p, "/admin" | "/admin/")
                && q.split('&').next() == Some("status");
            if !monitor_read && active_connection.is_none() {
                monitor.state(id, crate::monitor::State::HttpAdmission);
                // Keep only the bounded header/prefetch buffer while waiting.
                // peek observes FIN/RST without consuming a PUT/POST body.
                let admitted = tokio::select! {
                    permit = connections.clone().acquire_owned() => permit,
                    _ = admission_disconnected(stream) => { control.cancel(); return Ok(false); }
                };
                *active_connection = Some(admitted.map_err(std::io::Error::other)?);
            }
            if matches!(method.as_str(), "POST" | "PUT") {
                let deadline = tokio::time::Instant::now()
                    + std::time::Duration::from_secs(settings.active.body_seconds);
                while request.len() < header_end + content_length {
                    let count = (header_end + content_length - request.len()).min(buffer.len());
                    match tokio::time::timeout_at(deadline, stream.read(&mut buffer[..count])).await
                    {
                        Ok(Ok(n)) if n > 0 => request.extend_from_slice(&buffer[..n]),
                        _ => {
                            invalid = true;
                            break;
                        }
                    }
                }
                if invalid {
                    break message("400 Bad Request", "Incomplete request body");
                }
                let raw_spd = method == "PUT";
                context.body = request[header_end..header_end + content_length].to_vec();
                context.form = if raw_spd {
                    Vec::new()
                } else {
                    match crate::http_form::decode_request(
                        &context.target,
                        &content_type,
                        &request[header_end..header_end + content_length],
                    ) {
                        Ok((fields, uploads)) => {
                            context.uploads = uploads;
                            fields
                        }
                        Err(e) => break message("400 Bad Request", e),
                    }
                };
            }
            *pending = request.split_off(header_end + content_length);
            let tokens: Vec<_> = connection_tokens.split(',').map(str::trim).collect();
            keep_alive = allow_keep_alive
                && settings.active.keep_alive_seconds > 0
                && !tokens.contains(&"close")
                && (context.protocol == "HTTP/1.1" || tokens.contains(&"keep-alive"));
            if context.target == "/health" {
                break route(engine, &context.target);
            }
            let (status_path, status_query) = context
                .target
                .split_once('?')
                .unwrap_or((&context.target, ""));
            if matches!(status_path, "/admin" | "/admin/")
                && matches!(status_query.split('&').next(), Some("status" | "advanced"))
            {
                let advanced = status_query.split('&').next() == Some("advanced");
                if !advanced && method != "GET" {
                    break message("405 Method Not Allowed", "Monitor is read-only");
                }
                let permit = tokio::select! {
                    p = status_checks.clone().acquire_owned() => p.map_err(std::io::Error::other)?,
                    _ = disconnected(stream, pending) => { control.cancel(); return Ok(false); }
                };
                monitor.state(id, crate::monitor::State::Status);
                let e = engine.clone();
                let access = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let dir = e
                        .resolve_virtual_dir("/admin/")
                        .ok_or("Admin directory missing")?;
                    crate::auth::check(&e, dir, authorization.as_deref())
                })
                .await;
                match access {
                    Ok(Ok(crate::auth::Access::Authenticated(user))) => {
                        monitor.user(id, &user.login)
                    }
                    Ok(Ok(_)) => {
                        let mut r =
                            message("401 Unauthorized", "Administrator authorization required");
                        r.headers
                            .push(("WWW-Authenticate".into(), "BASIC realm=\"KODEKS\"".into()));
                        break r;
                    }
                    _ => {
                        break message("500 Internal Server Error", "Monitor authentication failed")
                    }
                }
                if advanced {
                    let settings = settings.clone();
                    let engine=engine.clone();
                    break tokio::task::spawn_blocking(move || {
                        settings.advanced(&engine,&method, &context.form)
                    })
                    .await
                    .unwrap_or_else(|_| {
                        message("500 Internal Server Error", "Settings operation failed")
                    });
                }
                break Response {
                    status: "200 OK",
                    mime: "text/html; charset=utf-8",
                    body: if crate::monitor::is_status_snapshot(&context.target) {
                        monitor.snapshot_html()
                    } else {
                        monitor.html()
                    }.into_bytes(),
                    location: None,
                    headers: vec![("Cache-Control".into(), "no-store".into())],
                };
            }
            if static_cache::candidate(&context) {
                // Bounded independently of monitor authentication and KS. On
                // saturation use the ordinary dispatcher, with its admission limits.
                if let Ok(permit) = dispatcher.static_checks.clone().try_acquire_owned() {
                    let cache = dispatcher.static_cache.clone();
                    let e = engine.clone();
                    let request = context.clone();
                    let auth = authorization.clone();
                    let scope = control.clone();
                    let answer = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        let _scope = crate::execution::Scope::enter(scope);
                        cache.serve(&e, &request, auth.as_deref())
                    });
                    let result = tokio::select! {
                        result = answer => result,
                        _ = disconnected(stream, pending) => { control.cancel(); return Ok(false); }
                    };
                    match result {
                        Ok(Some(response)) => break response,
                        Ok(None) => {}
                        Err(_) => {
                            break message(
                                "500 Internal Server Error",
                                "Static resource worker failed",
                            )
                        }
                    }
                }
            }
            let (reply, answer) = tokio::sync::oneshot::channel();
            let (chunks, events) = streaming::channel();
            context.response_stream = Some(chunks);
            let http11 = context.protocol == "HTTP/1.1";
            monitor.state(id, crate::monitor::State::Admission);
            let submitted = tokio::select! {
                result = dispatcher.submit(id, context, authorization, reply, control.clone()) => result,
                _ = disconnected(stream, pending) => { control.cancel(); return Ok(false); }
            };
            if submitted.is_err() {
                break message(
                    "503 Service Unavailable",
                    "KS dispatcher stopped",
                );
            }
            match streaming::wait(
                stream, pending, events, answer, keep_alive, http11,
                &settings.active, monitor, id, &control,
            ).await? {
                streaming::Answer::Buffered(response) => break response,
                streaming::Answer::Sent(keep_alive) => return Ok(keep_alive),
            }
        }
    };
    monitor.state(id, crate::monitor::State::Writing);
    monitor.response_error(id, &response);
    let content_type = response
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.as_str())
        .unwrap_or(response.mime);
    keep_alive &= !shutdown::requested();
    let connection = if keep_alive { "keep-alive" } else { "close" };
    let mut header = format!("HTTP/1.1 {}\r\nContent-Type: {content_type}\r\nConnection: {connection}\r\nX-Content-Type-Options: nosniff\r\n", response.status);
    if !matches!(response.status, "204 No Content" | "304 Not Modified") {
        header.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    }
    if keep_alive {
        header.push_str(&format!(
            "Keep-Alive: timeout={}\r\n",
            settings.active.keep_alive_seconds
        ));
    }
    for (name, value) in &response.headers {
        if !name.eq_ignore_ascii_case("content-type") {
            header.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    if let Some(loc) = response.location {
        header.push_str(&format!("Location: {loc}\r\n"));
    }
    header.push_str("\r\n");
    tokio::time::timeout(
        std::time::Duration::from_secs(settings.active.write_seconds),
        async {
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(&response.body).await?;
            if !keep_alive {
                stream.shutdown().await?;
            }
            Ok::<(), std::io::Error>(())
        },
    )
    .await
    .map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::TimedOut, "HTTP response write timeout")
    })??;
    monitor.finish(
        id,
        response.status,
        if response.status.starts_with('2') || response.status.starts_with('3') {
            crate::monitor::State::Done
        } else {
            crate::monitor::State::Error
        },
    );
    Ok(keep_alive)
}
