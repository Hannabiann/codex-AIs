use crate::{
    db::fields::Record,
    ks,
};
#[path = "distribution.rs"]
pub(crate) mod distribution;
#[path = "system_settings.rs"]
mod system_settings;
#[path = "kod_restore.rs"]
pub(crate) mod kod_restore;
#[path = "basis_picker.rs"]
mod basis_picker;
#[path = "registry_html.rs"]
mod registry_html;
#[path = "registry_group.rs"]
mod registry_group;
#[derive(Debug)]
pub struct VmError(pub String);

pub fn named_with_startup(
    engine: &crate::db::Db4Engine,
    dir: &crate::db::VirtualDir,
    name: &str,
) -> Result<Option<Record>, String> {
    create_runtime(engine, dir.clone())
        .map_err(|e| e.0)?
        .read_named_document(name)
}
pub fn read_with_startup(
    engine: &crate::db::Db4Engine,
    dir: &crate::db::VirtualDir,
    oid: u32,
) -> Result<Option<Record>, String> {
    create_runtime(engine, dir.clone())
        .map_err(|e| e.0)?
        .read_loaded_document(oid)
}

pub fn execute_with_startup(
    engine: &crate::db::Db4Engine,
    dir: &crate::db::VirtualDir,
    record: &Record,
    object: &str,
) -> Result<Vec<u8>, VmError> {
    let mut runtime = create_runtime(engine, dir.clone())?;
    let ast = runtime.record_program(record, 3, object).map_err(VmError)?
        .ok_or_else(|| VmError(format!("{object}: executable attribute missing")))?;
    let html = runtime
        .render(&ast)
        .map_err(|e| VmError(format!("{object}: {e}")))?;
    if let Some(bytes) = runtime.take_binary_output() { return Ok(bytes); }
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(&html);
    if errors {
        return Err(VmError("output cannot be encoded as Windows-1251".into()));
    }
    Ok(bytes.into_owned())
}

fn create_runtime<'a>(
    engine: impl std::ops::Deref<Target = crate::db::Db4Engine> + Clone + 'a,
    dir: crate::db::VirtualDir,
) -> Result<ks::runtime::Runtime<'a>, VmError> {
    create_runtime_mode(engine, dir, false, None, Default::default()).map(|(runtime, _)| runtime)
}
fn create_runtime_mode<'a>(
    engine: impl std::ops::Deref<Target = crate::db::Db4Engine> + Clone + 'a,
    dir: crate::db::VirtualDir,
    replica: bool,
    catalog: Option<&ks::database::CatalogMounts>,
    names: ks::runtime::shared_state::CatalogNames,
) -> Result<(ks::runtime::Runtime<'a>, Option<ks::runtime::shared_state::Defaults>), VmError> {
    let root = engine
        .volumes
        .first()
        .and_then(|v| v.path.parent())
        .ok_or_else(|| VmError("data root missing".into()))?
        .to_owned();
    let schema = engine.schema_for_dir(&dir).map_err(VmError)?;
    let mut host = crate::db::context::Contexts::new(engine.clone(), &dir).map_err(VmError)?;
    if let Some(catalog) = catalog {
        ks::database::DatabaseHost::restore_catalog(&mut host, catalog).map_err(VmError)?;
    }
    let mut runtime = ks::runtime::Runtime::new(&dir.path)
        .with_schema(schema)
        .with_directory_properties(&dir.properties)
        .with_data_root(&root.to_string_lossy())
        .with_database_host(host)
        .with_registry(&engine.registry)
        .with_application_config(&engine.web_config)
        .with_http_paths(&engine.virtual_dirs, names)
        .with_replica_startup(replica);
    // A transferable startup has already run on the catalog owner. Reusing
    // its state must not execute I/O, timer or registry calls a second time.
    if catalog.is_some() {
        return Ok((runtime, None));
    }
    let defaults = if replica { None } else { runtime.startup_defaults() };
    if let Some(startup) = engine.named(&dir.mapped_to, "startup").map_err(VmError)? {
        if let Err(e) = runtime.load_startup_record(&startup) {
            let diagnostic = runtime.take_error_diagnostic();
            if !crate::execution::cancelled() {
                crate::runtime_logs::error_detail("KS startup", &format!("url={}/startup error={e}", dir.path), &diagnostic);
            }
            runtime.end_request();
            return Err(VmError(format!("{}/startup: {e}", dir.mapped_to)));
        }
        if std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
            eprintln!(
                "KS startup completed: {} instructions",
                runtime.instruction_count()
            );
        }
    }
    Ok((runtime, defaults))
}
#[derive(Default)]
pub struct Sessions {
    failures: std::collections::HashMap<String, String>,
    runtimes: std::collections::HashMap<String, ks::runtime::Runtime<'static>>,
    owner: Option<tokio::sync::mpsc::Sender<WarmRequest>>,
    shared_catalogs: SharedCatalogs,
}
#[derive(Clone, Default)]
pub(crate) struct SharedCatalogs {
    pub(crate) http_timers: Option<ks::scheduler::HttpTimers>,
    directories: std::sync::Arc<std::sync::RwLock<std::collections::HashMap<String, std::sync::Arc<ks::runtime::shared_state::Globals>>>>,
    names: ks::runtime::shared_state::CatalogNames,
}
pub(crate) struct WarmRequest {
    pub dir: crate::db::VirtualDir,
    pub reply: std::sync::mpsc::Sender<Result<std::sync::Arc<ks::runtime::shared_state::Globals>, String>>,
}
impl Sessions {
    pub fn replica(owner: tokio::sync::mpsc::Sender<WarmRequest>, shared_catalogs: SharedCatalogs) -> Self {
        Self {
            owner: Some(owner),
            shared_catalogs,
            ..Default::default()
        }
    }
    pub(crate) fn with_catalogs(shared_catalogs: SharedCatalogs) -> Self {
        Self { shared_catalogs, ..Default::default() }
    }
    pub fn warm(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
    ) -> Result<(), VmError> {
        self.ensure_runtime(engine, dir)
    }
    pub(crate) fn warm_shared(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
    ) -> Result<std::sync::Arc<ks::runtime::shared_state::Globals>, String> {
        self.ensure_runtime(engine, dir).map_err(|e| e.0)?;
        Ok(self.runtimes[&dir.path].shared_startup())
    }
    pub fn scheduled(&self) -> Vec<String> {
        self.runtimes
            .values()
            .flat_map(|r| r.scheduler.snapshot())
            .chain(self.shared_catalogs.http_timers.iter().flat_map(|timers|timers.snapshot()))
            .collect()
    }
    pub fn daily_time(&self, path: &str) -> Option<u16> {
        self.runtimes.values().find_map(|r| r.scheduler.daily_time(path))
    }
    pub fn read_named(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
        name: &str,
    ) -> Result<Option<Record>, String> {
        self.ensure_runtime(engine, dir).map_err(|e| e.0)?;
        self.runtimes[&dir.path].read_named_document(name)
    }
    pub fn read_record(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
        oid: u32,
    ) -> Result<Option<Record>, String> {
        self.ensure_runtime(engine, dir).map_err(|e| e.0)?;
        self.runtimes[&dir.path].read_loaded_document(oid)
    }
    pub fn execute_request(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
        record: &Record,
        object: &str,
        request: &crate::server::RequestContext,
    ) -> Result<(Vec<u8>, u16, Vec<(String, String)>), VmError> {
        // Retry the entire native cascade, not an individual record publication.
        // Discard its Runtime too: no draft/KS cache from an aborted attempt survives.
        let mut attempt = 0u32;
        loop {
            let result=self.execute_request_once(engine.clone(),dir,record,object,request);
            if result.as_ref().err().is_some_and(|e|crate::db::writer::cascade::retryable_conflict(&e.0))
                && !crate::execution::cancelled() {
                self.runtimes.remove(&dir.path);
                attempt = attempt.saturating_add(1);
                if let Some((monitor, id)) = &request.monitor {
                    monitor.retry(*id, attempt);
                }
                // Continuous reception used to exhaust three expensive attempts
                // and return 409. Wait cooperatively for a quiet write interval,
                // then re-run native KS; never weaken phantom/conflict checks.
                crate::db::writer::cascade::wait_for_retry(attempt).map_err(VmError)?;
                if let Some((monitor, id)) = &request.monitor {
                    monitor.state(*id, crate::monitor::State::Running);
                }
                continue;
            }
            if result.as_ref().err().is_some_and(|e|crate::db::writer::cascade::is_conflict(&e.0)) {
                if object == "processingEletters" {
                    return Ok(("Письмо изменено другим запросом. Повторите приём статуса.".as_bytes().to_vec(),
                        409, vec![("Content-Type".into(), "text/plain; charset=utf-8".into())]));
                }
                let text="<!doctype html><meta charset=windows-1251><title>Удаление не выполнено</title><h1>База изменяется другими запросами</h1><p>Изменения этого удаления не сохранены. Повторите удаление после завершения одновременных операций.</p>";
                return Ok((encoding_rs::WINDOWS_1251.encode(text).0.into_owned(),409,vec![("Content-Type".into(),"text/html; charset=windows-1251".into())]));
            }
            return result;
        }
    }
    fn execute_request_once(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
        record: &Record,
        object: &str,
        request: &crate::server::RequestContext,
    ) -> Result<(Vec<u8>, u16, Vec<(String, String)>), VmError> {
        // Authentication runs in the catalog which registered CheckUser.
        // The HTTP ACL has already been checked, before any KS invocation.
        let identity = if request.user.is_some() {
            let users = match engine.web_config.get("AuthScript") {
                Some(crate::db::ConfigValue::Text(script)) => engine.virtual_dirs.iter()
                    .find(|d| d.mapped_to.eq_ignore_ascii_case(script)),
                _ => None,
            }.ok_or_else(|| VmError("Authentication catalog missing".into()))?;
            self.ensure_runtime(engine.clone(), users)?;
            match self.runtimes.get_mut(&users.path).unwrap()
                .check_identity(dir, request).map_err(VmError)? {
                Some(identity) => Some(identity),
                None => return Ok((b"Authorization required".to_vec(), 401, vec![
                    ("WWW-Authenticate".into(), "BASIC realm=\"KODEKS\"".into()),
                ])),
            }
        } else { None };
        self.ensure_runtime(engine.clone(), dir)?;
        if dir.mapped_to.eq_ignore_ascii_case("admin.dbs") && object == "pref" {
            let descriptors = self
                .runtimes
                .iter()
                .map(|(path, runtime)| (path.clone(), runtime.backup_descriptors()))
                .collect::<Vec<_>>();
            let runtime = self.runtimes.get_mut(&dir.path).unwrap();
            for (path, files) in descriptors {
                if !files.is_empty() {
                    runtime.set_backup_descriptors(&path, files);
                }
            }
        }
        let cascade=if (dir.path.trim_end_matches('/')=="/20a" && object.eq_ignore_ascii_case("DeleteObject")
            && request.method=="POST" && request.user.is_some() && !crate::server::deletion_preview(request))
            || kod_restore::classic_save(request)
            // The access database can be the last of several volumes
            // updated by a single account request. Commit them together.
            || (dir.path.trim_end_matches('/') == "/99" && object.eq_ignore_ascii_case("createnewuser")
                && request.user.is_some())
            || (dir.path.trim_end_matches('/') == "/20a" && object == "mgmt"
                && request.method == "POST" && request.user.is_some()
                && request.form.iter().any(|(name, _)| name.eq_ignore_ascii_case("sdir")))
            || (dir.path.trim_end_matches('/') == "/20a" && object == "processingEletters"
                && request.method == "POST" && request.user.is_some() && !request.uploads.is_empty()) {
            let root=engine.volumes.first().and_then(|v|v.path.parent()).ok_or_else(||VmError("Data root missing".into()))?;
            Some(crate::db::writer::cascade::Transaction::begin(root).map_err(VmError)?)
        }else{None};
        let _report = if crate::server::report_snapshot(dir, object, request) {
            let root = engine.volumes.first().and_then(|v| v.path.parent()).ok_or_else(|| VmError("Data root missing".into()))?;
            let cached = if object.eq_ignore_ascii_case("DeleteObject")
                && crate::ks_policy::fast_paths_enabled() {
                crate::deletion_preview::cached(request, &dir.path)
            } else { None };
            Some(match cached {
                Some(job) => crate::db::writer::report::Guard::resume(root, job.view.clone()),
                None => crate::db::writer::report::Guard::begin(root),
            }.map_err(VmError)?)
        } else { None };
        let mut result = (|| {
            // This native extension consumes uploads directly. Do not inject
            // repeated binary fields into KS globals or clone their payloads.
            if dir.path.trim_end_matches('/') == "/20a" && object == "ispravlenieForm" && kod_restore::is_route(&request.target) {
                return kod_restore::page(&engine, self.runtimes.get_mut(&dir.path).unwrap(), request).map_err(VmError);
            }
            if dir.path.trim_end_matches('/')=="/20a" && object=="adminsettings" {
                self.runtimes.get_mut(&dir.path).unwrap().load_system_settings_view().map_err(VmError)?;
            }
            if let Some((code, message)) = self.runtimes.get_mut(&dir.path).unwrap()
                .begin_request(request, identity).map_err(VmError)? {
                return Ok((encoding_rs::WINDOWS_1251.encode(message).0.into_owned(), code,
                    vec![("Content-Type".into(), "text/plain; charset=windows-1251".into())]));
            }
            if dir.path.trim_end_matches('/') == "/20a" && object.eq_ignore_ascii_case("regGroupRegistry") {
                let runtime = self.runtimes.get_mut(&dir.path).unwrap();
                if let Some(reply) =
                    registry_group::guard(&engine, request, runtime).map_err(VmError)?
                {
                    return Ok(reply);
                }
            }
            // Only the authenticated administrator's explicit settings submit
            // may update the shared options. The KS script owns their format.
            if dir.path.trim_end_matches('/') == "/20a"
                && object == "reestr_bankrot"
                && crate::server::registry_settings_save(request)
            {
                if let Some(reply) = distribution::guard_child(&engine, request).map_err(VmError)? {
                    return Ok(reply);
                }
                self.runtimes
                    .get_mut(&dir.path)
                    .unwrap()
                    .allow_document_writes(true);
            }
            let settings_file = if dir.path.trim_end_matches('/') == "/20a"
                && object == "RaspredSettingsBlockedInnForJudges" {
                if let Some(reply) = distribution::guard_child(&engine, request).map_err(VmError)? { return Ok(reply); }
                let (guard, reply) = distribution::blocking::begin(&engine, request).map_err(VmError)?;
                if let Some(reply) = reply { return Ok(reply); }
                Some(guard)
            } else { None };
            if dir.path.trim_end_matches('/')=="/20a" && object=="adminsettings" {
                if let Some(reply)=system_settings::guard(&engine,request,self.runtimes.get_mut(&dir.path).unwrap()).map_err(VmError)? {return Ok(reply);}
            }
            if dir.path.trim_end_matches('/') == "/20a"
                && matches!(
                    object,
                    "raspred_settings" | "raspredkategory" | "change_difficult_katsp" | "restorekp"
                )
            {
                let runtime = self.runtimes.get_mut(&dir.path).unwrap();
                // The native settings page is readable by authenticated /20a
                // users. Keep the administrator check on changes and on the
                // child operations, some of which can write during GET.
                if object != "raspred_settings" || !matches!(request.method.as_str(), "GET" | "HEAD") {
                    if let Some(reply) = distribution::guard_child(&engine, request).map_err(VmError)? {
                        return Ok(reply);
                    }
                }
                runtime.allow_document_writes(request.method == "POST");
                if object == "raspred_settings" {
                    if let Some(reply) =
                        distribution::guard_compiled(&engine, runtime, request).map_err(VmError)?
                    {
                        return Ok(reply);
                    }
                }
            }
            if dir.path.trim_end_matches('/') == "/20a"
                && object.eq_ignore_ascii_case("Raspred_Del_Auto")
            {
                // The native entry refreshes working judge factors while
                // opening the form, before the assignment POST. Its compiled
                // access checks still run for both requests.
                self.runtimes
                    .get_mut(&dir.path)
                    .unwrap()
                    .allow_document_writes(request.user.is_some());
            }
            if (object.eq_ignore_ascii_case("reportForPostServices")
                // The stock range page emits free, locked and expired ranges
                // in that order. Send completed sections while the remaining
                // KS/SQL scan runs; the runtime enables this only for mode=1.
                || object.eq_ignore_ascii_case("regletters")
                || object.eq_ignore_ascii_case("DeleteObject") && crate::server::deletion_preview(request)
                    && crate::ks_policy::fast_paths_enabled())
                && dir.mapped_to.eq_ignore_ascii_case("spb.dbs")
                && matches!(request.method.as_str(), "GET" | "POST")
            {
                if let Some(sender) = &request.response_stream {
                    self.runtimes.get_mut(&dir.path).unwrap()
                        .enable_report_stream(sender.clone(), object.eq_ignore_ascii_case("DeleteObject"));
                }
            }
            let mut body = self.render_record(dir, record, object)?;
            if dir.path.trim_end_matches('/') == "/20a" && object == "classifforispr" {
                body = basis_picker::decorate(body, &self.runtimes[&dir.path], request).map_err(VmError)?;
            }
            if dir.path.trim_end_matches('/') == "/20a" && object == "ispravlenieForm" && request.target.split('&').any(|p| p == "bkod=1") && request.method == "GET" {
                body = kod_restore::decorate(body);
            }
            if object == "raspred_settings" {
                body = distribution::decorate_compiled(
                    &engine,
                    &self.runtimes[&dir.path],
                    request,
                    body,
                )
                .map_err(VmError)?;
            }
            let (code, mut headers) = self.runtimes[&dir.path]
                .response_headers(body.is_empty())
                .map_err(VmError)?;
            self.runtimes[&dir.path].complete_error_body(code, &mut body, &mut headers);
            let successful = code < 400 && !self.runtimes[&dir.path].failed_output_status();
            if successful {
                self.runtimes[&dir.path].verify_letter_attachment(request).map_err(VmError)?;
                self.runtimes[&dir.path].verify_package().map_err(VmError)?;
                if dir.path.trim_end_matches('/')=="/20a" && object=="adminsettings" {
                    if let Err(error) = self.runtimes.get_mut(&dir.path).unwrap().commit_system_settings() {
                        return Ok(system_settings::save_error(&error));
                    }
                    body=system_settings::decorate(&self.runtimes[&dir.path].settings_revision,body).map_err(VmError)?;
                }
            }
            if let Some(guard) = settings_file {
                if successful { guard.commit().map_err(VmError)?; }
                body = distribution::blocking::decorate(&guard, request, body).map_err(VmError)?;
                headers.push(("Cache-Control".into(), "no-store".into()));
            }
            if matches!(object, "raspred_settings" | "adminsettings") {
                headers.push(("Cache-Control".into(), "no-store".into()));
            }
            Ok((body, code, headers))
        })();
        if let Some(status) = self.runtimes[&dir.path].archive_denial() {
            let mut headers = vec![("Content-Type".into(), "text/plain; charset=utf-8".into())];
            let text = if status == 405 {
                headers.push(("Allow".into(), "POST".into()));
                "Изменения в архиве принимаются только через POST."
            } else {
                "Нет доступа к записи выбранных объектов архива."
            };
            result = Ok((text.as_bytes().to_vec(), status, headers));
        }
        if self.runtimes[&dir.path].receipt_archive_occupied() {
            result = Ok(("Файл ответа уже существует. Статус и вложение не изменены.".as_bytes().to_vec(),
                409, vec![("Content-Type".into(), "text/plain; charset=utf-8".into())]));
        }
        // Native KS may catch an interrupted DB read and render an error page.
        // A changed transaction must retry even when that script returned normally.
        if cascade.is_some() && crate::db::writer::cascade::changed_since_begin()
            && !crate::execution::cancelled() {
            result=Err(VmError(crate::db::writer::cascade::conflict_error()));
        }
        if let Some(cascade)=cascade {
            if result.as_ref().is_ok_and(|(_,code,_)|*code<400)
                && !self.runtimes[&dir.path].failed_output_status() {
                if let Err(error)=cascade.commit(){result=Err(VmError(error));}
            }else{drop(cascade);}
        }
        // Also restore on script/host errors, before any scheduled task can run.
        if let Some(e) = result.as_ref().err().filter(|e| {
            !crate::db::writer::cascade::is_conflict(&e.0) && !crate::execution::cancelled()
        }) {
            let diagnostic = self.runtimes.get_mut(&dir.path).unwrap().take_error_diagnostic();
            if let Some((monitor, id)) = &request.monitor {
                monitor.ks_error(*id, &request.target, &e.0, &diagnostic);
            } else {
                crate::runtime_logs::error_detail("KS", &format!("url={} error={}", crate::runtime_logs::diagnostic_url(&request.target), e.0), &diagnostic);
            }
        }
        // The transport may already have a response for a failed KS request.
        // Only expose this after all rollback and error handling. The internal
        // failure still invalidates the worker and cannot turn into a commit.
        let runtime = self.runtimes.get_mut(&dir.path).unwrap();
        let page = result.as_ref().err()
            .filter(|e| !crate::db::writer::cascade::is_conflict(&e.0))
            .and_then(|_| runtime.script_error_page());
        runtime.end_request();
        if self.owner.is_some() && crate::execution::cancelled()
            || object.eq_ignore_ascii_case("DeleteObject") && result.is_err() {
            self.runtimes.remove(&dir.path);
        }
        page.map_or(result, Ok)
    }
    pub fn execute_scheduled(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
        record: &Record,
        object: &str,
        target: &str,
    ) -> Result<(u16, Vec<u8>), VmError> {
        // Internal timer names and resources dispatch directly. Ordinary
        // entries go through the registered callback without a login. This
        // rule belongs only to the private At queue, never to HTTP.
        if !object.starts_with('~') && !object.contains('.') {
            let configured = match engine.web_config.get("AuthScript") {
                Some(crate::db::ConfigValue::Text(script)) if !script.is_empty() => Some(script),
                _ => None,
            };
            if let Some(script) = configured {
                let users = engine.virtual_dirs.iter()
                    .find(|d| d.mapped_to.eq_ignore_ascii_case(script))
                    .ok_or_else(|| VmError("Authentication catalog missing".into()))?;
                self.ensure_runtime(engine.clone(), users)?;
                let status = self.runtimes.get_mut(&users.path).unwrap()
                    .check_timer_access(dir, target).map_err(VmError)?;
                if !matches!(status, 0 | 200) {
                    return Ok((status, Vec::new()));
                }
            } else if dir.access.is_some() || dir.auth.contains_key("Access") {
                return Ok((401, Vec::new()));
            }
        }
        self.ensure_runtime(engine, dir)?;
        let result = (|| {
            self.runtimes
                .get_mut(&dir.path)
                .unwrap()
                .begin_scheduled_request(target)
                .map_err(VmError)?;
            self.render_record(dir, record, object)
        })();
        // Drop the job's URI, User and locals on both success and failure.
        if let Err(e) = &result {
            let diagnostic = self.runtimes.get_mut(&dir.path).unwrap().take_error_diagnostic();
            crate::runtime_logs::error_detail("At KS", &format!("url={} error={}", crate::runtime_logs::diagnostic_url(target), e.0), &diagnostic);
        }
        // Queue objects and signals are shared across the catalog's executors.
        if let Err(VmError(message)) = &result {
            if let Err(error) = self.runtimes.get_mut(&dir.path).unwrap().fail_scheduled_job(message) {
                crate::runtime_logs::error("At queue failure status", &error);
            }
        }
        self.runtimes.get_mut(&dir.path).unwrap().end_request();
        result.map(|body| (200, body))
    }
    fn ensure_runtime(
        &mut self,
        engine: std::sync::Arc<crate::db::Db4Engine>,
        dir: &crate::db::VirtualDir,
    ) -> Result<(), VmError> {
        if let Some(error) = self.failures.get(&dir.path) {
            return Err(VmError(error.clone()));
        }
        if !self.runtimes.contains_key(&dir.path) {
            if self.runtimes.len() + self.failures.len() >= 32 {
                return Err(VmError("KS catalog context limit (32)".into()));
            }
            let profile = std::env::var_os("KODEKS_PROFILE")
                .is_some_and(|s| s == "1")
                .then(std::time::Instant::now);
            let ready = self.shared_catalogs.directories.read()
                .map_err(|_| VmError("KS catalog state poisoned".into()))?.get(&dir.path).cloned();
            let globals = if ready.is_some() { ready } else if let Some(owner) = &self.owner {
                let (reply, receive) = std::sync::mpsc::channel();
                owner
                    .try_send(WarmRequest { dir: dir.clone(), reply })
                    .map_err(|_| VmError("Catalog owner unavailable".into()))?;
                // One initialization barrier, never a lock around HTTP work.
                // Replica startup must not replace the owner's live counters.
                Some(loop {
                    crate::execution::check().map_err(VmError)?;
                    match receive.recv_timeout(std::time::Duration::from_millis(50)) {
                        Ok(result) => break result.map_err(VmError)?,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Err(VmError("Catalog owner unavailable".into())),
                    }
                })
            } else { None };
            let wait = profile.map(|t| t.elapsed()).unwrap_or_default();
            let catalog = globals.as_ref().and_then(|g| g.catalog());
            let attached = catalog.is_some();
            let (mut runtime, defaults) =
                match create_runtime_mode(engine.clone(), dir.clone(), self.owner.is_some(), catalog, self.shared_catalogs.names.clone()) {
                    Ok(r) => r,
                    Err(e) => {
                        if !crate::execution::cancelled() {
                            crate::runtime_logs::error("KS initialization", &format!("{}: {}", dir.path, e.0));
                        }
                        if !crate::execution::cancelled() {
                            self.failures.insert(dir.path.clone(), e.0.clone());
                        }
                        return Err(e);
                    }
                };
            let loaded = profile.map(|t| t.elapsed()).unwrap_or_default();
            runtime.scheduler.attach(self.shared_catalogs.http_timers.clone());
            let globals = runtime.share_startup(globals, defaults).map_err(VmError)?;
            if let Some(started) = profile {
                eprintln!(
                    "KS startup profile: dir={} replica={} attached={} owner_wait_us={} load_us={} share_us={}",
                    dir.path, self.owner.is_some(), attached, wait.as_micros(), (loaded - wait).as_micros(),
                    (started.elapsed() - loaded).as_micros(),
                );
            }
            if self.owner.is_none() {
                self.shared_catalogs.directories.write().map_err(|_| VmError("KS catalog state poisoned".into()))?
                    .insert(dir.path.clone(), globals);
            }
            // Failed startup never activates its pending At tasks.
            self.runtimes.insert(dir.path.clone(), runtime);
        }
        Ok(())
    }
    fn render_record(
        &mut self,
        dir: &crate::db::VirtualDir,
        record: &Record,
        object: &str,
    ) -> Result<Vec<u8>, VmError> {
        let runtime = self.runtimes.get_mut(&dir.path).unwrap();
        // Work size is determined by the connected court database. Ordinary
        // requests, cascades and reports have no instruction-count quota.
        let ast = runtime.record_program(record, 3, &format!("{}/{}", dir.mapped_to, object))
            .map_err(VmError)?.ok_or_else(|| VmError(format!("{object}: executable attribute missing")))?;
        let rendered = runtime.render(&ast);
        // Failed reports must not leak their timings into the next request.
        runtime.finish_function_profile();
        let html = rendered.map_err(|e| VmError(format!("{object}: {e}")))?;
        if std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
            eprintln!(
                "KS request {object} completed: {} instructions",
                runtime.instruction_count()
            );
        }
        let controls = crate::settings::browser_controls();
        let html = if let Some(bytes) = runtime.take_binary_output() {
            if !controls || !bytes.trim_ascii_start().starts_with(b"<") {
                return Ok(bytes);
            }
            let (_, headers) = runtime.response_headers(false).map_err(VmError)?;
            let Some(page) = registry_html::streamed_form(&bytes, &headers) else {
                return Ok(bytes);
            };
            page
        } else {
            html
        };
        if html.is_empty() {
            return Ok(Vec::new());
        }
        let html = if controls {
            registry_html::adapt(crate::classifier_html::adapt(html))
        } else { html };
        let html = if dir.mapped_to.eq_ignore_ascii_case("admin.dbs") { crate::runtime_logs::admin_html(html, object) } else { html };
        let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&html);
        if bad {
            return Err(VmError("output cannot be encoded as Windows-1251".into()));
        }
        Ok(bytes.into_owned())
    }
    pub fn due(&mut self) -> Result<Vec<String>, String> {
        let (now, day, minute) = ks::scheduler::clock()?;
        Ok(self
            .runtimes
            .values_mut()
            .flat_map(|r| r.scheduler.due(now, day, minute))
            .collect())
    }
}
