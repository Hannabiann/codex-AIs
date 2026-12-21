//! Completed preview identities and their database view. Paging never runs
//! deletion and never reuses these identities for the write operation.
use crate::{db::writer::report, server::RequestContext};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TTL: Duration = Duration::from_secs(30 * 60);
pub(crate) const PAGE: usize = 200;
#[derive(Clone)]
pub(crate) struct Request {
    owner: String,
    path: String,
    hole: bool,
    pub token: String,
    pub page: usize,
    pub find: Option<u32>,
}
pub(crate) struct Job {
    pub view: report::Token,
    pub ids: Vec<u32>,
    pub token: String,
    pub oid: u32,
    pub scope: u32,
    pub cascade: bool,
    pub all: bool,
    owner: String,
    path: String,
    created: Instant,
}
fn cache() -> &'static Mutex<HashMap<String, Arc<Job>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Job>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}
fn prune(jobs: &mut HashMap<String, Arc<Job>>) {
    jobs.retain(|_, j| j.created.elapsed() < TTL);
}
impl Request {
    pub fn parse(request: &RequestContext, path: &str) -> Option<Self> {
        if !request.target.split_once('?').is_some_and(|(_,q)|q.split('&').next().is_some_and(|command|command.eq_ignore_ascii_case("deleteobject")))
            || !crate::server::deletion_preview(request) {
            return None;
        }
        let user = request.user.as_ref()?;
        let query = request.target.split_once('?').map_or("", |(_, q)| q);
        let mut values = HashMap::new();
        for part in query.split('&') {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            let key = crate::server::percent_decode(key).ok()?;
            if key.starts_with("codex_preview") || key == "fhole" {
                if values
                    .insert(key, crate::server::percent_decode(value).ok()?)
                    .is_some()
                {
                    return None;
                }
            }
        }
        for (key, value) in &request.form {
            if key.starts_with("codex_preview") || key == "fhole" {
                values.insert(key.clone(), value.clone());
            }
        }
        let token = values.get("codex_preview").cloned().unwrap_or_default();
        if !token.is_empty() && (token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return None;
        }
        Some(Self {
            owner: format!("{}:{}", user.oid, user.login),
            path: path.into(),
            hole: values.get("fhole").is_some_and(|v| v == "1"),
            token,
            page: values
                .get("codex_preview_page")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1)
                .saturating_sub(1),
            find: values.get("codex_preview_oid").and_then(|s| s.parse().ok()),
        })
    }
    pub fn job(&self) -> Option<Arc<Job>> {
        let mut jobs = cache().lock().ok()?;
        prune(&mut jobs);
        jobs.get(&self.token)
            .filter(|j| j.owner == self.owner && j.path == self.path)
            .cloned()
    }
    pub fn save(
        &self,
        mut ids: Vec<u32>,
        oid: u32,
        scope: u32,
        cascade: bool,
        all: bool,
    ) -> Result<Arc<Job>, String> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        static CLEANER: OnceLock<Result<(), String>> = OnceLock::new();
        CLEANER
            .get_or_init(|| {
                std::thread::Builder::new()
                    .name("preview-cache".into())
                    .spawn(|| loop {
                        std::thread::sleep(Duration::from_secs(30));
                        if let Ok(mut jobs) = cache().lock() {
                            prune(&mut jobs);
                        }
                    })
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(Clone::clone)?;
        ids.shrink_to_fit();
        let token = format!(
            "{:016x}{:016x}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos() as u64,
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        let job = Arc::new(Job {
            view: report::capture().ok_or("Preview snapshot is absent")?,
            ids,
            token: token.clone(),
            oid,
            scope,
            cascade,
            all,
            owner: self.owner.clone(),
            path: self.path.clone(),
            created: Instant::now(),
        });
        let mut jobs = cache().lock().map_err(|_| "Preview cache poisoned")?;
        prune(&mut jobs);
        while jobs.len() >= 4 {
            let key = jobs
                .iter()
                .min_by_key(|(_, j)| j.created)
                .unwrap()
                .0
                .clone();
            jobs.remove(&key);
        }
        jobs.insert(token, job.clone());
        Ok(job)
    }
}
pub(crate) fn cached(request: &RequestContext, path: &str) -> Option<Arc<Job>> {
    Request::parse(request, path)?.job()
}
fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
impl Job {
    pub fn page(&self, request: &Request) -> (Vec<u32>, String) {
        let pages = self.ids.len().div_ceil(PAGE);
        let found = request
            .find
            .and_then(|id| self.ids.iter().position(|&v| v == id));
        let page = found
            .map_or(request.page, |at| at / PAGE)
            .min(pages.saturating_sub(1));
        let begin = page * PAGE;
        let end = (begin + PAGE).min(self.ids.len());
        let base=format!("{}?DeleteObject&prevdoc={}&fview=1&fser=0&deleteobj={}&flong={}&codex_preview={}&fhole={}",self.path.trim_end_matches('/'),self.oid,u8::from(self.cascade),u8::from(self.all),self.token,u8::from(request.hole));
        let message = if request.find.is_some() && found.is_none() {
            "Объект не найден. "
        } else {
            ""
        };
        let html = format!(
            r#"<tr><td colspan="4"><div class="codex-preview-pages" data-base="{}" style="display:flex;gap:10px;flex-wrap:wrap;align-items:center;padding:8px">
<strong>Всего объектов: {}</strong><span>Показаны {}–{}.</span>
<a href="{}&amp;codex_preview_page=1">В начало</a><a href="{}&amp;codex_preview_page={}">Назад</a>
<label>Страница <input data-page type="number" min="1" max="{pages}" value="{}" style="width:100px"></label><span>из {pages}</span>
<button type="button" data-go>Перейти</button><a href="{}&amp;codex_preview_page={}">Далее</a><a href="{}&amp;codex_preview_page={pages}">В конец</a>
<label>Внутренний номер <input data-oid style="width:120px"></label><button type="button" data-find>Найти</button>
<span>{message}Список сохраняется 30 минут. <a href="{}?DeleteObject&amp;prevdoc={}&amp;fview=1&amp;deleteobj={}&amp;flong={}">Перестроить</a></span>
<script>(function(){{var root=document.currentScript.parentNode,base=root.getAttribute('data-base');function navigate(href){{var url=new URL(href,location.href),form=root.closest('form');['fhole','vdoc','area','nelem','npage','context'].forEach(function(name){{var field=form&&form.elements[name];if(field)url.searchParams.set(name,field.type==='checkbox'?(field.checked?'1':'0'):field.value);}});location.href=url.href;}}root.querySelectorAll('a').forEach(function(a){{a.onclick=function(e){{e.preventDefault();navigate(a.href);}};}});root.querySelector('[data-go]').onclick=function(){{navigate(base+'&codex_preview_page='+encodeURIComponent(root.querySelector('[data-page]').value));}};root.querySelector('[data-find]').onclick=function(){{navigate(base+'&codex_preview_oid='+encodeURIComponent(root.querySelector('[data-oid]').value));}};}})();</script></div></td></tr>"#,
            escape(&base),
            self.ids.len(),
            begin + 1,
            end,
            escape(&base),
            escape(&base),
            page.max(1),
            page + 1,
            escape(&base),
            (page + 2).min(pages),
            escape(&base),
            escape(self.path.trim_end_matches('/')),
            self.oid,
            u8::from(self.cascade),
            u8::from(self.all)
        );
        (self.ids[begin..end].to_vec(), html)
    }
}
