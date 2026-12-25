//! Request IDs are logical operations, never Tokio task or OS thread IDs.
//! The lock protects small snapshots only; KS and authentication never hold it.
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
#[path = "monitor_html.rs"]
mod html;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Headers,
    HttpAdmission,
    Admission,
    Queued,
    Running,
    Retrying,
    Status,
    Writing,
    Done,
    Error,
    Cancelling,
    Cancelled,
}
impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Headers => "Чтение HTTP",
            Self::HttpAdmission => "Ожидание допуска HTTP",
            Self::Admission => "Ожидание места в очереди KS",
            Self::Queued => "Очередь",
            Self::Running => "Выполнение KS/DB",
            Self::Retrying => "Ожидание повторной транзакции",
            Self::Status => "Монитор: проверка доступа",
            Self::Writing => "Отправка HTTP",
            Self::Done => "Завершено",
            Self::Error => "Ошибка",
            Self::Cancelling => "Отмена запрошена",
            Self::Cancelled => "Отменено",
        }
    }
}
#[derive(Clone)]
struct Entry {
    id: u64,
    job: bool,
    url: String,
    source: String,
    user: String,
    start: u64,
    tick: Instant,
    elapsed: Option<u128>,
    state: State,
    result: String,
    disconnected: bool,
    executor: Option<usize>,
    group: &'static str,
    method: String,
    error_logged: bool,
    monitor_poll: bool,
}
#[derive(Default)]
struct Inner {
    next: u64,
    active: BTreeMap<u64, Entry>,
    history: VecDeque<Entry>,
    scheduled: Vec<String>,
    connections: usize,
}
pub struct Monitor {
    inner: Mutex<Inner>,
    profile: bool,
    resources: crate::resource_monitor::Resources,
    settings: crate::settings::Settings,
    workers: crate::worker_config::Selection,
    admission: OnceLock<[Arc<tokio::sync::Semaphore>; 3]>,
    http_admission: OnceLock<Arc<tokio::sync::Semaphore>>,
}
impl Default for Monitor {
    fn default() -> Self {
        let settings = crate::settings::Settings::default();
        let workers = settings.workers.resolve(settings.interface_workers);
        Self::new(settings, workers)
    }
}
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub fn is_status_snapshot(target: &str) -> bool {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    matches!(path, "/admin" | "/admin/")
        && query.split('&').next() == Some("status")
        && query.split('&').any(|p| p == "snapshot=1")
}
/// Only numeric document coordinates survive. Tokens, search terms and forms do not.
pub fn safe_url(s: &str) -> String {
    let (path, query) = s.split_once('?').unwrap_or((s, ""));
    let mut result = path
        .chars()
        .filter(|c| !c.is_control())
        .take(256)
        .collect::<String>();
    for (i, pair) in query
        .split('&')
        .filter(|s| !s.is_empty())
        .take(12)
        .enumerate()
    {
        result.push(if i == 0 { '?' } else { '&' });
        match pair.split_once('=') {
            Some((key, value))
                if matches!(key, "nd" | "nh" | "na" | "mode")
                    && value.len() <= 10
                    && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                result.push_str(pair)
            }
            Some((key, _)) => {
                result.extend(
                    key.chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .take(32),
                );
                result.push_str("=[скрыто]");
            }
            None => result.extend(
                pair.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '~' | '.'))
                    .take(64),
            ),
        }
    }
    result
}
impl Monitor {
    pub fn new(
        settings: crate::settings::Settings,
        workers: crate::worker_config::Selection,
    ) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            profile: std::env::var_os("KODEKS_PROFILE").is_some_and(|s| s == "1"),
            resources: crate::resource_monitor::Resources::default(),
            settings,
            workers,
            admission: OnceLock::new(),
            http_admission: OnceLock::new(),
        }
    }
    pub fn start_resources(&self) {
        self.resources.start();
    }
    pub fn bind_admission(&self, queues: [Arc<tokio::sync::Semaphore>; 3]) {
        let _ = self.admission.set(queues);
    }
    pub fn bind_http_admission(&self, slots: Arc<tokio::sync::Semaphore>) {
        let _ = self.http_admission.set(slots);
    }
    pub fn active_users(&self) -> usize {
        self.inner
            .lock()
            .unwrap()
            .active
            .values()
            .filter(|e| !e.user.is_empty())
            .map(|e| e.user.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    }
    pub fn start(&self, url: &str, source: &str, job: bool) -> u64 {
        let mut m = self.inner.lock().unwrap();
        m.next += 1;
        let id = m.next;
        m.active.insert(
            id,
            Entry {
                id,
                job,
                url: safe_url(url),
                source: source.into(),
                user: String::new(),
                start: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
                tick: Instant::now(),
                elapsed: None,
                state: if job { State::Queued } else { State::Headers },
                result: String::new(),
                disconnected: false,
                executor: None,
                group: if job { "Владелец" } else { "" },
                method: if job { "At".into() } else { String::new() },
                error_logged: false,
                monitor_poll: !job && is_status_snapshot(url),
            },
        );
        id
    }
    pub fn connected(&self) {
        self.inner.lock().unwrap().connections += 1;
    }
    fn connection_closed(&self) {
        let mut m = self.inner.lock().unwrap();
        m.connections = m.connections.saturating_sub(1);
    }
    pub fn executor(&self, id: u64, worker: usize) {
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) {
            e.executor = Some(worker);
        }
    }
    pub fn group(&self, id: u64, group: &'static str) {
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) {
            e.group = group;
        }
    }
    pub fn target(&self, id: u64, url: &str) {
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) {
            e.url = safe_url(url);
            e.monitor_poll = !e.job && is_status_snapshot(url);
        }
    }
    pub fn method(&self, id: u64, method: &str) {
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) { e.method = method.chars().take(16).collect(); }
    }
    pub fn response_error(&self, id: u64, response: &crate::server::Response) {
        if !matches!(response.status.as_bytes().first(), Some(b'4' | b'5')) || response.status.starts_with("401 ") { return; }
        if response.status.starts_with("499 ") { return; }
        let context = {
            let mut inner = self.inner.lock().unwrap();
            let Some(e) = inner.active.get_mut(&id) else { return };
            if e.error_logged { return; }
            e.error_logged = true;
            Self::log_context(e)
        };
        let detail = if response.mime.starts_with("text/plain") {
            let bytes = &response.body[..response.body.len().min(16384)];
            if response.mime.contains("windows-1251") { crate::db::decode(bytes) } else { String::from_utf8_lossy(bytes).into_owned() }
        } else { "Сервер вернул страницу ошибки".into() };
        crate::runtime_logs::error("request", &format!("{context} status={} error={detail}", response.status));
    }
    pub fn ks_error(&self, id: u64, target: &str, error: &str, detail: &str) {
        let context = {
            let mut inner = self.inner.lock().unwrap();
            let Some(e) = inner.active.get_mut(&id) else { return };
            e.error_logged = true;
            Self::log_context_url(e, &crate::runtime_logs::diagnostic_url(target))
        };
        crate::runtime_logs::error_detail("request KS", &format!("{context} error={error}"), detail);
    }
    fn log_context(e: &Entry) -> String {
        Self::log_context_url(e, &e.url)
    }
    fn log_context_url(e: &Entry, url: &str) -> String {
        let clean = crate::runtime_logs::field;
        format!("id={} kind={} client=\"{}\" user=\"{}\" executor={} method={} url=\"{}\" elapsed_ms={}",
            e.id, if e.job {"At"} else {"HTTP"}, clean(&e.source), clean(&e.user), e.executor.unwrap_or(0),
            clean(&e.method), clean(url), e.tick.elapsed().as_millis())
    }
    pub fn user(&self, id: u64, user: &str) {
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) {
            e.user = user.chars().take(128).collect();
        }
    }
    pub fn state(&self, id: u64, state: State) {
        let mut sample = None;
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) {
            e.state = if e.disconnected && matches!(state, State::Running | State::Retrying) {
                State::Cancelling
            } else {
                state
            };
            if self.profile && matches!(state, State::Admission | State::Queued | State::Running | State::Writing) {
                sample = Some((e.group, e.tick.elapsed().as_micros()));
            }
        }
        if let Some((group, us)) = sample {
            eprintln!("HTTP profile: id={id} group={group} state={state:?} elapsed_us={us}");
        }
    }
    pub fn retry(&self, id: u64, attempt: u32) {
        if let Some(e) = self.inner.lock().unwrap().active.get_mut(&id) {
            e.state = if e.disconnected {
                State::Cancelling
            } else {
                State::Retrying
            };
            e.result = format!("Повтор {attempt} после конфликта записи");
        }
    }
    pub fn finish(&self, id: u64, result: &str, state: State) {
        let mut m = self.inner.lock().unwrap();
        if let Some(mut e) = m.active.remove(&id) {
            // Poll failures remain visible; successful monitoring must not
            // evict real operations from the bounded history or fill access.log.
            if e.monitor_poll && result.starts_with("200 ") && state == State::Done {
                return;
            }
            e.elapsed = Some(e.tick.elapsed().as_millis());
            e.result = result.into();
            e.state = state;
            let line = format!("{} result=\"{}\" state={:?}", Self::log_context(&e), crate::runtime_logs::field(result), state);
            m.history.push_front(e);
            m.history.truncate(self.settings.history);
            drop(m);
            crate::runtime_logs::access(&line);
        }
    }
    pub fn closed(&self, id: u64) {
        let mut m = self.inner.lock().unwrap();
        if let Some(e) = m.active.get_mut(&id) {
            e.disconnected = true;
            if matches!(e.state, State::Queued | State::Running | State::Retrying | State::Cancelling) {
                e.state = State::Cancelling;
                return;
            }
        }
        drop(m);
        self.finish(id, "клиент отключён", State::Cancelled);
    }
    pub fn schedules(&self, rows: Vec<String>) {
        self.inner.lock().unwrap().scheduled = rows;
    }

}
pub struct ConnectionGuard {
    pub monitor: std::sync::Arc<Monitor>,
}
impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.monitor.connection_closed();
    }
}
pub struct RequestGuard {
    pub monitor: std::sync::Arc<Monitor>,
    pub id: u64,
    pub control: std::sync::Arc<crate::execution::Control>,
}
impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.control.cancel();
        self.monitor.closed(self.id);
    }
}
