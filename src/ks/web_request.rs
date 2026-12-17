//! Host objects for one authenticated HTTP request. Passwords never enter KS.
use super::*;



fn object(fields: HashMap<String, Value>) -> Value {
    Value::ReadOnlyObject(Rc::new(RefCell::new(fields)))
}
fn auth_param(values: &std::collections::BTreeMap<String, crate::db::ConfigValue>) -> Value {
    let mut fields = config(values);
    fields.insert("\0typename".into(), Value::String("AuthParam".into()));
    object(fields)
}
fn config(
    values: &std::collections::BTreeMap<String, crate::db::ConfigValue>,
) -> HashMap<String, Value> {
    values
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                match value {
                    crate::db::ConfigValue::Text(s) => Value::String(s.clone().into()),
                    crate::db::ConfigValue::Integer(n) => Value::numeric(*n as f64),
                    crate::db::ConfigValue::Invalid(s) => Value::Unavailable(s.clone()),
                },
            )
        })
        .collect()
}
impl Runtime<'_> {
    pub(super) fn get_find_objects(&mut self, values: &[Value]) -> Result<Value, Fault> {
        if values.len()>3 || values.iter().take(2).any(|v|!matches!(v,Value::Null))
            || values.get(2).is_some_and(|v|!matches!(v,Value::Null|Value::Bool(_))) {
            return Err("GetFindObjects optional arguments not implemented".into());
        }
        let Value::Application(app) = self.get("Application")? else {
            return Err("FindObjects application missing".into());
        };
        let pool = array([]);
        app.borrow_mut()
            .insert("\0find_objects".into(), pool.clone());
        let ids = {
            let host = self
                .dbhost
                .as_ref()
                .ok_or("FindObjects requires database")?
                .borrow();
            let schema = host.schema(0)?;
            let area = schema
                .areas
                .get(&8)
                .ok_or("FindObjects topic area absent")?;
            host.query(
                0,
                &format!("SELECT OID FROM \"{}\"", area.name.replace('"', "\"\"")),
            )?
        };
        let defer = !self.document_write_allowed && !self.scheduled_request
            && crate::ks_policy::enabled(crate::ks_policy::Shortcut::LazyTopicFilters);
        for id in ids {
            let record = self.read_document(id, 0)?;
            for field in record
                .fields
                .iter()
                .filter(|f| f.id == 20 && f.wire_type == 5)
            {
                if let crate::db::fields::Value::Integer(script) = field.value {
                    let previous = std::mem::replace(&mut self.defer_topic_filters, defer);
                    let result = self.execute_document(script, 0, 3, Some(self.document(id, 0)));
                    self.defer_topic_filters = previous;
                    result?;
                }
            }
        }
        Ok(pool)
    }
    pub(super) fn find_attrs(&mut self, values:&[Value])->Result<Value,Fault>{
        let [Value::Array(selected)]=values else{return Err("FindAttrs expects an array of search branches".into());};
        let Value::Application(app)=self.get("Application")? else{return Err("Application missing".into());};
        let pool=app.borrow().get("\0find_objects").cloned().ok_or("Search branches missing")?;
        let count=selected.borrow().get("length").ok_or("Array length missing")?.number()? as usize;
        let mut attrs=Vec::new();let mut area=None;let mut seen=std::collections::HashSet::new();
        for i in 0..count {
            let index=selected.borrow().get(&i.to_string()).cloned().unwrap_or(Value::Null).text();
            let branch=self.member(pool.clone(),index)?;
            let a=self.member(branch.clone(),"Area".into())?.number()? as u16;
            area=Some(if area.is_none_or(|old|old==a){a}else{u16::MAX});
            let fields=self.member(branch,"\0find_fields".into())?;
            if let Value::Array(fields)=fields {
                let count=fields.borrow().get("length").ok_or("Array length missing")?.number()? as usize;
                for i in 0..count {
                    let item=fields.borrow().get(&i.to_string()).ok_or("Find attribute missing")?.text();
                    let (number,name)=item.split_once(';').unwrap_or((&item,""));
                    let attr=number.trim().parse::<u16>().map_err(|_|"Invalid find attribute")?;
                    if seen.insert((a,attr)) {
                        // KS returns the label verbatim, including any space
                        // following the separator in the topic definition.
                        attrs.push(object(HashMap::from([
                            ("Name".into(), Value::String(name.into())),
                            ("Attr".into(), Value::numeric(attr as f64)),
                            ("Area".into(), Value::numeric(a as f64)),
                        ])));
                    }
                }
            }
        }
        let result=array(attrs);
        if let Value::Array(m)=&result {
            let mut m=m.borrow_mut();m.insert("\0enumerate_numeric".into(),Value::Bool(true));
            m.insert("Area".into(),Value::numeric(area.unwrap_or(u16::MAX) as f64));
            m.insert("GetLinks".into(),Value::Native("findAttrs.GetLinks".into()));
        }
        Ok(result)
    }
    pub(super) fn add_find_object(&mut self, values: Vec<Value>) -> Result<Value, Fault> {
        if !(6..=7).contains(&values.len()) {
            return Err("FindObjects.AddObject expects topic, section, area, name, conditions, parent[, fields]".into());
        }
        let Value::Application(app) = self.get("Application")? else {
            return Err("FindObjects application missing".into());
        };
        let Some(Value::Array(pool)) = app.borrow().get("\0find_objects").cloned() else {
            return Err("FindObjects collection is not active".into());
        };
        let length = pool.borrow()["length"].number()? as usize;
        if length >= 256 {
            return Err("FindObjects limit".into());
        }
        let level = if matches!(values[5], Value::Null) {
            0.0
        } else {
            self.member(values[5].clone(), "Level".into())?.number()? + 1.0
        };
        // The public KS property is Condition (a List). FindAttrs also
        // needs the metadata supplied by the topic, but it is not a public
        // Fields property and must not appear in property enumeration.
        let item = object(HashMap::from([
            ("Razdel".into(), values[1].clone()),
            ("Area".into(), values[2].clone()),
            ("Name".into(), values[3].clone()),
            ("Condition".into(), values[4].clone()),
            ("Level".into(), Value::numeric(level)),
            (
                "\0find_fields".into(),
                values.get(6).cloned().unwrap_or(Value::Null),
            ),
        ]));
        pool.borrow_mut().insert(length.to_string(), item.clone());
        pool.borrow_mut()
            .insert("length".into(), Value::numeric((length + 1) as f64));
        Ok(item)
    }
    fn check_request_key(&self, key: &str) -> Result<(), String> {
        if key.starts_with('\0')
            || matches!(
                key,
                "this"
                    | "Base"
                    | "Path"
                    | "AuthParam"
                    | "Globals"
                    | "WorkJud"
                    | "WorkYear"
                    | "Request"
                    | "Server"
                    | "Application"
                    | "UserBase"
                    | "Output"
                    | "DriverManager"
                    | "RegistryRoot"
                    | "Document"
                    | "Array"
                    | "Object"
                    | "Math"
                    | "parseInt"
                    | "parseFloat"
                    | "String"
                    | "Number"
                    | "Boolean"
                    | "eval"
                    | "escape"
                    | "unescape"
                    | "InetConnection"
                    | "FindOrCreateHashObject"
                    | "toLog"
            )
        {
            return Err("reserved request parameter".into());
        }
        if self.scopes[0].borrow().get(key).is_some_and(|v| {
            !matches!(
                v,
                Value::Null | Value::String(_) | Value::Number(_) | Value::Bool(_)
            )
        }) {
            return Err("request parameter cannot replace a runtime object".into());
        }
        Ok(())
    }
    fn bind_request_parameter(&mut self, connection: &Object, name: &str, value: Value) -> Result<(), String> {
        // kodweb normalizes HTTP names, not KS identifiers. Keep one value on
        // Connection: lexical mirrors become stale after assignment or delete.
        let name = name.to_lowercase();
        self.check_request_key(&name)?;
        self.scopes[0].borrow_mut().remove(&name);
        connection.borrow_mut().insert(name.clone(), value);
        if !self.request_parameters.contains(&name) {
            self.request_parameters.push(name);
        }
        Ok(())
    }
    /// Inspect the same decoded form/query value that the KS dispatcher sees.
    pub(crate) fn request_mode_is(&self, mode: &str) -> bool {
        self.request_parameters.iter().any(|key| key == "mode")
            && matches!(self.scopes[0].borrow().get("this"), Some(Value::Object(dir))
                if dir.borrow().get("mode").is_some_and(|v| v.text() == mode))
    }

    pub fn with_http_paths(self, dirs: &[crate::db::VirtualDir]) -> Self {
        if let Some(dir) = dirs.iter().find(|d| d.path == self.path) {
            if let Value::Object(this) = &self.scopes[0].borrow()["this"] {
                this.borrow_mut()
                    .insert("AuthParam".into(), auth_param(&dir.auth));
            }
        }
        // PathPool enumerates the routing table: longest paths first, then name.
        // This is observable in the original menu (/100..170 precede /10..98).
        let mut ordered: Vec<_> = dirs.iter().collect();
        ordered.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
        });
        let paths = array(ordered.into_iter().map(|dir| {
            let mut fields = config(&dir.properties);
            fields.insert("\0typename".into(), Value::String("BaseVirtualDir".into()));
            fields.insert(
                "\0mapped".into(),
                Value::String(dir.mapped_to.clone().into()),
            );
            fields.insert("AuthParam".into(), auth_param(&dir.auth));
            // The original routing entries expose the configured BaseN mounts
            // as a one-based vol array. Export opens a separate database from
            // these descriptors; preserve RedactN, without sharing foreign
            // runtime handles. Document writes still require a write-capable
            // request/job and a writable mount in the receiving database.
            let mut volumes = HashMap::new();
            let mut index = 1usize;
            while let Some(crate::db::ConfigValue::Text(path)) =
                dir.properties.get(&format!("Base{index}"))
            {
                let path = self.data_root.as_ref().map_or_else(
                    || path.clone(),
                    |root| {
                        crate::db::script_volume_path(std::path::Path::new(root), path)
                            .to_string_lossy()
                            .into_owned()
                    },
                );
                volumes.insert(
                    index.to_string(),
                    object(HashMap::from([(
                        "vol".into(),
                        object(HashMap::from([
                            ("FileName".into(), Value::String(path.into())),
                            (
                                "OpenExclusive".into(),
                                Value::Bool(
                                    match dir.properties.get(&format!("Exclusive{index}")) {
                                        Some(crate::db::ConfigValue::Integer(n)) => *n != 0,
                                        Some(crate::db::ConfigValue::Text(s)) => s == "1",
                                        _ => false,
                                    },
                                ),
                            ),
                            (
                                "readOnly".into(),
                                Value::Bool(!match dir.properties.get(&format!("Redact{index}")) {
                                    Some(crate::db::ConfigValue::Integer(n)) => *n != 0,
                                    Some(crate::db::ConfigValue::Text(s)) => s == "1",
                                    _ => false,
                                }),
                            ),
                        ])),
                    )])),
                );
                index += 1;
            }
            volumes.insert("length".into(), Value::numeric(index as f64));
            fields.insert("vol".into(), Value::Array(Rc::new(RefCell::new(volumes))));
            object(fields)
        }));
        if let Some(Value::Application(app)) = self.scopes[0].borrow().get("Application") {
            app.borrow_mut().insert("Paths".into(), paths);
        }
        self
    }
    // Native List(area, Application.Paths[i]) searches the selected directory,
    // not the caller's database. An admin lookup must not run the other KS
    // startup or share the other executor's database handle.
    pub(super) fn path_base(&self, dir: &Object) -> Result<Option<Value>, Fault> {
        if !dir.borrow().contains_key("\0mapped")
            || !self.settings_paths().iter().any(|p| Rc::ptr_eq(p, dir))
        {
            return Ok(None);
        }
        if let Some(db @ Value::Database(_)) = dir.borrow().get("\0path_base").cloned() {
            return Ok(Some(db));
        }
        let path = dir
            .borrow()
            .get("Path")
            .map(Value::text)
            .unwrap_or_default();
        let db = if path.eq_ignore_ascii_case(&self.path) {
            self.database_for(0)?
        } else if self.path.trim_matches('/').eq_ignore_ascii_case("admin") {
            let scope = self
                .dbhost
                .as_ref()
                .ok_or("DataBase host not configured")?
                .borrow_mut()
                .open_catalog(&path)?;
            let Some(scope) = scope else { return Ok(None) };
            self.database_for(scope)?
        } else {
            return Ok(None);
        };
        dir.borrow_mut().insert("\0path_base".into(), db.clone());
        Ok(Some(db))
    }
    /// Only serializable backup descriptors cross catalog scopes. Functions and
    /// database handles belong to their original runtime and are never shared.
    pub fn backup_descriptors(&self) -> Vec<(String, String, String)> {
        let Ok(Value::Object(dir)) = self.get("this") else {
            return vec![];
        };
        let Some(Value::Array(files)) = dir.borrow().get("copy_files").cloned() else {
            return vec![];
        };
        let files = files.borrow();
        let count = files
            .get("length")
            .and_then(|v| v.number().ok())
            .unwrap_or(0.0) as usize;
        (0..count.min(64))
            .filter_map(|i| {
                let Value::Object(file) = files.get(&i.to_string())? else {
                    return None;
                };
                let file = file.borrow();
                Some((
                    file.get("Name")?.text(),
                    file.get("To")?.text(),
                    file.get("Desc")?.text(),
                ))
            })
            .collect()
    }
    pub fn set_backup_descriptors(&mut self, path: &str, files: Vec<(String, String, String)>) {
        let Ok(Value::Application(app)) = self.get("Application") else {
            return;
        };
        let Some(Value::Array(paths)) = app.borrow().get("Paths").cloned() else {
            return;
        };
        for value in paths.borrow().values() {
            let Value::ReadOnlyObject(dir) = value else {
                continue;
            };
            if dir.borrow().get("Path").map(Value::text).as_deref() != Some(path) {
                continue;
            }
            let descriptors = array(files.iter().map(|(name, to, desc)| {
                object(HashMap::from([
                    ("Name".into(), Value::String(name.clone().into())),
                    ("To".into(), Value::String(to.clone().into())),
                    ("Desc".into(), Value::String(desc.clone().into())),
                ]))
            }));
            dir.borrow_mut()
                .insert("copy_files".into(), descriptors.clone());
            dir.borrow_mut().insert(
                "Globals".into(),
                object(HashMap::from([("copy_files".into(), descriptors)])),
            );
        }
    }
    /// An HTTP rejection stops dispatch before the mounted script runs.
    pub fn begin_request(&mut self, request: &crate::server::RequestContext)
        -> Result<Option<(u16, &'static str)>, String> {
        self.preview_request = crate::deletion_preview::Request::parse(request, &self.path);
        self.begin_connection(request, false)
    }
    /// Only the in-process At dispatcher calls this entry point. A scheduler
    /// Connection has a Request, but no HTTP protocol or authenticated user.
    pub fn begin_scheduled_request(&mut self, target: &str) -> Result<(), String> {
        self.preview_request = None;
        self.begin_connection(
            &crate::server::RequestContext {
                target: target.into(),
                ..Default::default()
            },
            true,
        ).map(|_| ())
    }
    fn begin_connection(
        &mut self,
        request: &crate::server::RequestContext,
        scheduled: bool,
    ) -> Result<Option<(u16, &'static str)>, String> {
        self.end_request();
        self.refresh_system_settings()?;
        self.scheduled_request = scheduled;
        // The scheduler invokes stored jobs; ordinary requests must already
        // have passed the HTTP authentication layer. KS decides business access.
        self.registry_write_allowed = scheduled || request.user.is_some();
        let (path, query) = request
            .target
            .split_once('?')
            .unwrap_or((&request.target, ""));
        let command = query.split('&').next().unwrap_or("");
        let command = command.strip_suffix('=').unwrap_or(command);
        let mut participant_mode = String::new();
        for (key, value) in query.split('&').filter_map(|p| p.split_once('=')) {
            if crate::server::percent_decode(key)?.eq_ignore_ascii_case("mode") {
                participant_mode = crate::server::percent_decode(&value.replace('+', " "))?;
            }
        }
        for (key, value) in &request.form {
            if key.eq_ignore_ascii_case("mode") {
                participant_mode = value.clone();
            }
        }
        // Native registration reserves a case and its number while opening the
        // form; subsequent POSTs attach parties and complete the registration.
        // The complete postal range scan is read-only and can be larger than
        // one million rows. Other reports retain their materialized SQL cells.
        self.cursor_projections = !scheduled && matches!(path, "/20a" | "/20a/")
            && command.eq_ignore_ascii_case("regletters") && participant_mode == "1";
        self.registration_write_allowed = !scheduled
            && request.user.is_some()
            && matches!(path, "/20a" | "/20a/")
            && (matches!(command, "regdelo" | "regdoc")
                // The stock received-act form saves through AJAX GET. Its KS
                // assigns the incoming number using the same registration counter.
                || command.eq_ignore_ascii_case("regRegisterRecievedDocs")
                    && matches!(request.method.as_str(), "GET" | "POST")
                    && participant_mode == "3");
        self.attachment_write_allowed = self.registration_write_allowed
                && matches!(command, "regdelo" | "regdoc")
            || !scheduled
                && request.user.is_some()
                && matches!(path, "/20a" | "/20a/")
                && command == "savetempfile"
            || !scheduled
                && request.user.is_some()
                && matches!(path, "/99" | "/99/")
                && matches!(request.method.as_str(), "PUT" | "POST")
                && matches!(command, "savebinpdf" | "savesigforpdf");
        self.maintenance_upload.get_mut().take();
        self.package_import = None;
        self.maintenance_allowed = !scheduled && request.user.is_some()
            && request.method == "POST" && matches!(path, "/20a" | "/20a/")
            && command == "mgmt";
        self.archive_access = archive::Access::request(
            path, command, query, &request.method, request.user.is_some(),
            !request.body.is_empty() || !request.form.is_empty(), scheduled,
        );
        self.exchange_access.request = !scheduled && request.user.is_some()
            && request.method == "POST" && matches!(path, "/20a" | "/20a/")
            && command.eq_ignore_ascii_case("senddocs");
        // A manual transfer posts its own URL job then waits synchronously.
        // Only its authenticated submitter may join it on this executor.
        if self.exchange_access.request {
            self.exchange_access.join_mode = match participant_mode.as_str() {
                "1" => Some("11"),
                "4" => Some("12"),
                _ => None,
            };
        }
        self.exchange_access.scheduled = exchange::scheduled_target(scheduled, &self.path, &request.target);
        // After signing, Word calls the history script with an authenticated
        // GET. KS selects the owner (case, basis or act) from the event rules.
        self.history_callback = !scheduled && request.user.is_some()
            && request.method == "GET" && matches!(path, "/20a" | "/20a/")
            && command.eq_ignore_ascii_case("histfromspd")
            && request.body.is_empty() && request.form.is_empty() && request.uploads.is_empty();
        self.document_write_allowed = !scheduled
            && request.user.is_some()
            && (self.registration_write_allowed || self.history_callback || matches!(path, "/99" | "/99/")
                || self.exchange_access.request && matches!(participant_mode.as_str(), "2" | "5" | "10" | "15")
                // /users is authenticated against its own configured ACL before
                // KS starts. Its native account form saves groups, H (disabled)
                // and expiration in UserBase via POST users?users.
                || matches!(path, "/users" | "/users/")
                    && request.method == "POST" && command == "users"
                // The native calendar creates a missing year on opening it.
                // Vacation edits are submitted by its separate staff form.
                || matches!(path, "/20a" | "/20a/")
                    && (command == "newJudAndHoliday"
                        // The bankruptcy schedule initializes its column settings
                        // on first opening; both native forms persist them in DB4.
                        || command == "bankrotanshlag"
                        // The stock information system initializes/migrates
                        // named column settings on opening. Its admin group
                        // check controls explicit edits and default creation.
                        || command.eq_ignore_ascii_case("infSystem")
                        // The received-act form also removes a selected pending
                        // act via AJAX. Opening/filtering it cannot publish writes.
                        || command.eq_ignore_ascii_case("regRegisterRecievedDocs")
                            && matches!(request.method.as_str(), "GET" | "POST")
                            && participant_mode == "4"
                        || request.method == "POST" && command == "regletters"
                            && matches!(participant_mode.as_str(), "2" | "4" | "6")
                        || request.method == "POST" && command == "anshlag"
                        // Saving the electronic execution document persists its
                        // XML, attachment streams and digests in the same record.
                        || request.method == "POST" && command == "regElectroExecDoc"
                            && participant_mode == "2"
                        // Printing a case label stores its barcode and subject.
                        // Selecting a case/template and barcode-only export do not.
                        || request.method == "POST" && command.eq_ignore_ascii_case("sticker")
                            && matches!(participant_mode.as_str(), "3" | "sticker_print")
                        || request.method == "POST" && matches!(command, "makeVacation" | "regassessors")
                        // The original assessor form removes a period by AJAX GET.
                        || command == "regassessors" && request.method == "GET" && participant_mode == "5")
                || matches!(path, "/20a" | "/20a/") && command == "commonajaxpm"
                    && matches!(participant_mode.as_str(), "11"|"12"|"14"|"27"|"34")
                || matches!(path, "/20a" | "/20a/")
                    && request.method == "POST"
                    // mgmt verifies the stock mode ACL before executing its
                    // maintenance callback. Merely opening a form cannot write.
                    && matches!(command, "ispravlenieForm" | "DeleteObject" | "statcard171" | "statcard111" | "mgmt"));
        self.schedule_export_allowed = self.document_write_allowed
            && matches!(path, "/20a" | "/20a/") && command == "anshlag"
            && request.method == "POST";
        self.http_input = InputStream::value(&request.body);
        let Value::Object(directory) = self.get("this").map_err(|e| e.to_string())? else {
            return Err("catalog object missing".into());
        };
        self.request_baseline = Some((
            self.scopes[0].borrow().clone(),
            directory.clone(),
            directory.borrow().clone(),
        ));
        self.scopes[0]
            .borrow_mut()
            .insert("socket".into(), Value::HttpOutput);
        // Startup libraries keep references to the virtual directory. A request
        // is a distinct Connection, never a mutation of that persistent object.
        let path_object = directory.clone();
        if path.trim_end_matches('/') == "/20a" && command.eq_ignore_ascii_case("infSystem") {
            path_object.borrow_mut().insert("SaveState".into(), Value::Native("path.SaveInformation".into()));
        }
        if self.exchange_access.request {
            path_object.borrow_mut().insert("SaveState".into(), Value::Native("path.SaveExchange".into()));
        }
        if path.trim_end_matches('/') == "/20a" && command == "raspred_settings" {
            path_object
                .borrow_mut()
                .insert("SaveState".into(), Value::Native("path.SaveState".into()));
        }
        if path.trim_end_matches('/') == "/20a" && command == "makeVacation" {
            path_object.borrow_mut().insert(
                "SaveState".into(),
                Value::Native("path.SaveCalendarAccess".into()),
            );
        }
        // A Connection owns only the current request. Copying the virtual
        // directory here leaks its settings and startup variables into KS
        // functions, where they can shadow the script's own declarations.
        // The directory itself stays available on Request.PathObject.
        let directory = Rc::new(RefCell::new(HashMap::<String, Value>::new()));
        directory
            .borrow_mut()
            .insert("\0typename".into(), Value::String("Connection".into()));
        self.scopes[0]
            .borrow_mut()
            .insert("this".into(), Value::Object(directory.clone()));
        self.http_stream = None;
        self.http_output.borrow_mut().clear();
        // These values describe this HTTP listener, independent of the legacy
        // server's compression and trusted-proxy configuration.
        let listener_globals = object(HashMap::from([
            ("DeflateLevel".into(), Value::numeric(0.0)),
            ("RealIP".into(), Value::numeric(0.0)),
        ]));
        path_object
            .borrow_mut()
            .insert("Globals".into(), listener_globals);
        if let Some(Value::Application(app)) = self.scopes[0].borrow().get("Application") {
            app.borrow_mut().insert(
                "CurrentUsers".into(),
                Value::numeric(
                    request
                        .monitor
                        .as_ref()
                        .map(|(m, _)| m.active_users())
                        .unwrap_or(usize::from(request.user.is_some())) as f64,
                ),
            );
        }
        self.http_output
            .borrow_mut()
            .insert("CharSet".into(), Value::String("windows-1251".into()));
        // This listener is mounted at the HTTP root; it has no reverse-proxy prefix.
        let server = object(HashMap::from([
            ("\0typename".into(), Value::String("Server".into())),
            ("prefix".into(), Value::String("".into())),
        ]));
        directory.borrow_mut().insert("Server".into(), server.clone());
        self.scopes[0].borrow_mut().insert("Server".into(), server);
        let Value::Object(dir) = self.get("this").map_err(|e| e.to_string())? else {
            return Err("catalog object missing".into());
        };
        for name in self.request_parameters.drain(..) {
            dir.borrow_mut().remove(&name);
        }
        dir.borrow_mut().remove("mode");
        let (_, query) = request
            .target
            .split_once('?')
            .unwrap_or((&request.target, ""));
        let query_fields = if command.eq_ignore_ascii_case("find") {
            crate::http_form::decode_for(&request.target, "application/x-www-form-urlencoded", query.as_bytes())?
        } else {
            // Only the first bare token selects a KS script. The rest are
            // empty string properties on Connection, including Word's
            // &setcond flag. Omitting it silently drops the SQL predicate.
            query.split('&').filter(|p| !p.is_empty()).enumerate()
                .filter_map(|(i, p)| p.split_once('=').or_else(|| (i != 0).then_some((p, ""))))
                .map(|(k, v)| Ok((
                    crate::server::percent_decode(k)?,
                    crate::server::percent_decode(&v.replace('+', " "))?,
                )))
                .collect::<Result<Vec<_>, String>>()?
        };
        // Never grant the general editor capability to the exchange endpoint.
        // Read the same decoded fields as KS and reject ambiguous receipts.
        if !scheduled && request.user.is_some() && request.method == "POST"
            && matches!(path, "/20a" | "/20a/")
            && (command == "processingEletters" || command == "regElectroExecDoc")
        {
            let get = |name: &str| {
                let mut values = query_fields.iter().chain(&request.form)
                    .filter(|(k, _)| k.eq_ignore_ascii_case(name));
                let (key, value) = values.next()?;
                (key == name && values.next().is_none()).then_some(value.as_str())
            };
            let mode = get("mode");
            if command == "processingEletters" && mode.is_none() && query_fields.iter()
                .chain(&request.form).any(|(k, v)| k.eq_ignore_ascii_case("mode") && v == "setLetterState")
            {
                return Ok(Some((400, "Неоднозначный режим приёма статуса ЭЗП.")));
            }
            let area = match (command, mode) {
                ("processingEletters", Some("setLetterState")) => Some(7367),
                ("regElectroExecDoc", Some("setExeDocState")) if request.uploads.is_empty() => Some(7505),
                _ => None,
            };
            if let Some(area) = area {
                let Some(oid) = get("oid").and_then(|v| v.parse::<u32>().ok()).filter(|&v| v != 0)
                    else { return Ok(Some((400, "Требуется один корректный номер объекта (oid)."))); };
                self.receipt_target = Some((area, oid));
            }
            if command == "processingEletters" {
                if query_fields.iter().chain(&request.form).any(|(k,_)| k.eq_ignore_ascii_case("pdffile")) {
                    return Ok(Some((400, "Поле pdffile должно содержать файл.")));
                }
                if !request.uploads.is_empty() && (!matches!(self.receipt_target, Some((7367,_)))
                    || !matches!(request.uploads.as_slice(), [f] if f.name == "pdffile" && !f.data.is_empty())) {
                    return Ok(Some((400, "Вложение допустимо только при приёме статуса ЭЗП.")));
                }
                if let Some(rejection) = self.prepare_letter_receipt(request)? {
                    return Ok(Some(rejection));
                }
            }
        }
        for (key, value) in query_fields {
            {
                self.check_request_key(&key)?;
                // Parameters cannot replace the execution database or directory metadata.
                if matches!(
                    key.as_str(),
                    "Base" | "Path" | "AuthParam" | "Globals" | "WorkJud" | "WorkYear"
                ) {
                    return Err("reserved request parameter".into());
                }
                self.bind_request_parameter(&dir, &key, Value::String(value.into()))?;
            }
        }
        for (key, value) in &request.form {
            self.check_request_key(key)?;
            if matches!(
                key.as_str(),
                "Base" | "Path" | "AuthParam" | "Globals" | "WorkJud" | "WorkYear"
            ) {
                return Err("reserved form parameter".into());
            }
            self.bind_request_parameter(&dir, key, Value::String(value.clone().into()))?;
        }
        for upload in &request.uploads {
            self.check_request_key(&upload.name)?;
            let value = if upload.name == "filekod" && crate::vm::kod_restore::classic_save(request) {
                InputStream::value(&crate::vm::kod_restore::prepare_classic(&upload.data)?)
            } else { InputStream::value(&upload.data) };
            self.bind_request_parameter(&dir, &upload.name, value)?;
        }
        if command == "raspred_settings" && request.method == "POST" {
            // Unchecked controls are absent HTTP arguments. Do not inherit the
            // previous directory value through Connection's global lookup.
            for name in crate::vm::distribution::setting_names() {
                if !request
                    .form
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case(name))
                {
                    self.bind_request_parameter(&dir, name, Value::Null)?;
                }
            }
        }
        // readVar(Connection) in the Word library assigns the keys of its
        // first input line to the request object, just like query parameters.
        if dir
            .borrow()
            .get("overfile")
            .is_some_and(|value| !matches!(value, Value::Null))
        {
            let line = request
                .body
                .split(|b| matches!(b, b'\r' | b'\n'))
                .next()
                .unwrap_or_default();
            for pair in line.split(|b| *b == b'&') {
                if let Some(at) = pair.iter().position(|b| *b == b'=') {
                    self.check_request_key(&crate::db::decode(&pair[..at]))?;
                }
            }
        }
        let user = if let Some(user) = &request.user {
            if self.user_scope.is_none() {
                let mut host = self
                    .dbhost
                    .as_ref()
                    .ok_or("user database host missing")?
                    .borrow_mut();
                let scope = host.create()?;
                let script = self
                    .config
                    .as_ref()
                    .and_then(|c| c.borrow().get("AuthScript").cloned())
                    .ok_or("AuthScript missing")?
                    .text();
                host.open(scope, &script, &[true])
                    .map_err(|e| format!("UserBase script: {e:?}"))?;
                host.open(scope, "ubase.db4", &[true])
                    .map_err(|e| format!("UserBase.Open: {e:?}"))?;
                self.user_scope = Some(scope);
            }
            let db = self
                .database_for(self.user_scope.unwrap())
                .map_err(|e| e.to_string())?;
            self.scopes[0]
                .borrow_mut()
                .insert("UserBase".into(), db.clone());
            if let Value::Application(app) = self.get("Application").map_err(|e| e.to_string())? {
                app.borrow_mut().insert(
                    "UserBase".into(),
                    object(HashMap::from([
                        ("Base".into(), db),
                        ("Path".into(), Value::String("/users".into())),
                    ])),
                );
            }
            object(HashMap::from([
                ("\0text".into(), Value::String(user.login.clone().into())),
                ("Name".into(), Value::String(user.login.clone().into())),
                ("FullName".into(), Value::String(user.full_name.clone().into())),
                ("LogID".into(), Value::numeric(user.oid as f64)),
                (
                    "Groups".into(),
                    array(user.groups.iter().map(|n| Value::numeric(*n as f64))),
                ),
            ]))
        } else {
            Value::Null
        };
        let fields = HashMap::from([
            (
                "AUTHORIZATION".into(),
                request
                    .authorization
                    .as_ref()
                    .map(|s| Value::String(s.clone().into()))
                    .unwrap_or(Value::Null),
            ),
            (
                "protocol".into(),
                if scheduled {
                    Value::Null
                } else {
                    Value::String(if request.protocol.is_empty() {
                        "HTTP/1.1".into()
                    } else {
                        request.protocol.clone().into()
                    })
                },
            ),
            (
                "method".into(),
                if scheduled {
                    Value::Null
                } else {
                    Value::String(if request.method.is_empty() {
                        "GET".into()
                    } else {
                        request.method.clone().into()
                    })
                },
            ),
            (
                "USER_AGENT".into(),
                Value::String(request.user_agent.clone().into()),
            ),
            (
                "nPath".into(),
                Value::numeric(
                    request
                        .target
                        .split('?')
                        .next()
                        .unwrap_or("")
                        .bytes()
                        .filter(|b| *b == b'/')
                        .count() as f64
                        - 2.0,
                ),
            ),
            ("User".into(), user),
            (
                "user".into(),
                request
                    .user
                    .as_ref()
                    .map(|u| Value::String(u.login.clone().into()))
                    .unwrap_or(Value::Null),
            ),
            ("PathObject".into(), Value::Object(path_object)),
            ("URI".into(), Value::String(request.target.clone().into())),
            (
                "URL".into(),
                Value::String(if scheduled {
                    self.path.trim_end_matches('/').into()
                } else {
                    request.target.split('?').next().unwrap_or("").into()
                }),
            ),
            (
                "URLdir".into(),
                Value::String(self.path.trim_end_matches('/').into()),
            ),
            ("QueryArgs".into(), Value::String(query.into())),
            ("HOST".into(), Value::String(request.host.clone().into())),
            ("COOKIE".into(), Value::String(request.cookie.clone().into())),
            (
                "IF_MODIFIED_SINCE".into(),
                Value::String(request.if_modified_since.clone().into()),
            ),
        ]);
        // mp_jobs changes URI and User while dispatching a queued job. HTTP
        // request metadata stays read-only and cannot impersonate this context.
        let mut fields = fields;
        fields.insert("\0typename".into(), Value::String("Request".into()));
        let value = if scheduled {
            Value::Object(Rc::new(RefCell::new(fields)))
        } else {
            object(fields)
        };
        self.scopes[0].borrow_mut().insert("Request".into(), value);
        directory
            .borrow_mut()
            .insert("Request".into(), self.scopes[0].borrow()["Request"].clone());
        Ok(None)
    }
    pub fn end_request(&mut self) {
        // An exception between postJob and waitForJobEnd cannot leave an
        // already claimed job running with no worker assigned to it.
        if self.exchange_access.reserved {
            self.exchange_access.reserved = false;
            if let Err(e) = self.fail_scheduled_job("Запрос завершён до выполнения задания") {
                crate::runtime_logs::error("Joined At job", &e);
            }
        }
        self.registry_write_allowed = false;
        if let Some((before, _)) = self.registry_overlay.take() {
            self.registry = Some(before);
            self.settings_generation = u64::MAX;
        }
        self.clear_error_diagnostic();
        self.abort_system_settings();
        // Fatal cancellation bypasses KS finally; do not strand a named lock.
        self.mutex_handles.retain(|handle| {
            if let Some(handle) = handle.upgrade() {
                if crate::execution::cancelled() {
                    let _ = handle.release();
                }
                true
            } else {
                false
            }
        });
        self.numeric_arrays.clear();
        self.schema_fields.clear();
        #[cfg(windows)]
        self.last_log.get_mut().take();
        self.document_write_allowed = false;
        self.history_callback = false;
        self.defer_topic_filters = false;
        self.receipt_target = None;
        self.letter_attachment = None;
        self.bras_export_allowed = false;
        self.cursor_projections = false;
        self.schedule_export_allowed = false;
        self.kod_snapshot_loaded = false;
        self.scheduled_request = false;
        self.registration_write_allowed = false;
        self.attachment_write_allowed = false;
        self.maintenance_upload.get_mut().take();
        self.package_import = None;
        self.maintenance_allowed = false;
        self.archive_access = archive::Access::default();
        self.exchange_access.abort();
        self.exchange_access = exchange::Access::default();
        for doc in self.document_edits.borrow().values() {
            doc.borrow_mut().locked = false;
        }
        self.document_edits.borrow_mut().clear();
        self.http_input = InputStream::value(&[]);
        if let Some(host) = &self.dbhost {
            host.borrow_mut().end_write_batches();
            host.borrow().finish_profile();
        }
        for object in self.document_vars.borrow().values() {
            object.borrow_mut().clear();
        }
        self.document_vars.borrow_mut().clear();
        self.closure_cells
            .borrow_mut()
            .retain(|cell| cell.strong_count() > 0);
        self.form_tabs.borrow_mut().clear();
        self.form_fields.borrow_mut().clear();
        self.context_marks.clear();
        self.rich_context_marks.clear();
        self.rtf_styles.borrow_mut().take();
        self.classes.end_request();
        if let Some(graph) = &self.shared_graph { graph.end_request(); }
        if let Some((globals, directory, properties)) = self.request_baseline.take() {
            *self.scopes[0].borrow_mut() = globals;
            *directory.borrow_mut() = properties;
        }
        self.request_parameters.clear();
        self.scheduled_job = None;
        self.shared_globals.shadows.clear();
        self.profile = None;
        self.output_stream = None;
        self.http_stream = None;
        self.release_unused_databases();
    }
    /// Only known native jobs with a recorded creator may write from At.
    /// Their submission and execution still pass through the native KS queue.
    pub(super) fn writable_job_principal(&self, script: &str) -> bool {
        let Ok(Value::Object(principal)) = self.get("mp_g_ascJobPrincipal") else {
            return false;
        };
        let principal = principal.borrow();
        let mode = principal.get("nJobPagemode").map(Value::text).unwrap_or_default();
        // Stored URL names can differ in case from the name used at submission
        // (regLetters in the volume, regletters in the HTTP request).
        self.path.trim_end_matches('/') == "/20a"
            && matches!(principal.get("sJobUrlName"), Some(Value::String(name)) if name.borrow().eq_ignore_ascii_case(script))
            && match script.to_ascii_lowercase().as_str() {
                "newjudandholiday" => mode == "3",
                "regletters" => matches!(mode.as_str(), "3" | "5" | "7"),
                "senddocs" => self.exchange_access.request
                    && self.exchange_access.join_mode == Some(mode.as_str()),
                _ => false,
            }
            && matches!(principal.get("oidJobCreator"), Some(Value::Number(oid)) if oid.is_finite() && *oid > 0.0)
    }
    /// Called from inside the synchronous postJob critical section, after
    /// the new job was appended. Do not post a second wakeup on the owner:
    /// the current executor would end up waiting on a worker in its own pool.
    pub(super) fn reserve_joined_job(&mut self) -> Result<bool, Fault> {
        let Some(mode) = self.exchange_access.join_mode else { return Ok(false); };
        if self.exchange_access.reserved || self.scheduled_job.is_some() || !self.exchange_access.request {
            return Ok(false);
        }
        let Value::Object(queue) = self.get("mp_g_JobsQueue")? else { return Ok(false); };
        let (next, jobs) = {
            let q = queue.borrow();
            let (Some(Value::Number(next)), Some(Value::Array(jobs))) =
                (q.get("nNextId"), q.get("aJobs")) else { return Ok(false); };
            (next.as_f64(), jobs.clone())
        };
        let pending = self.get("MP_AT_JOB_STATE_PENDING")?.number()?;
        let job = {
            let entries = jobs.borrow();
            let Some(Value::Number(n)) = entries.get("length") else { return Ok(false); };
            let Some(index) = (n.as_f64() as usize).checked_sub(1) else { return Ok(false); };
            let Some(Value::Object(job)) = entries.get(&index.to_string()) else { return Ok(false); };
            job.clone()
        };
        {
            let data = job.borrow();
            if !matches!(data.get("idJob"), Some(Value::Number(v)) if v.as_f64() == next - 1.0)
                || !matches!(data.get("nJobState"), Some(Value::Number(n)) if *n == pending)
                || !matches!(data.get("oidJobCreator"), Some(Value::Number(n)) if *n > 0.0)
                || !matches!(data.get("sJobUrlName"), Some(Value::String(s)) if s.borrow().eq_ignore_ascii_case("senddocs"))
                || !data.get("nJobPagemode").is_some_and(|v| v.text() == mode)
            {
                return Ok(false);
            }
        }
        self.assign_member(Value::Object(job.clone()), "nJobState".into(), self.get("MP_AT_JOB_STATE_EXECUTES")?)?;
        self.scheduled_job = Some(job.clone());
        self.exchange_access.reserved = true;
        self.assign_member(Value::Object(job), "sJobStatus".into(), Value::String("выполняется".into()))?;
        Ok(true)
    }

    /// Join a synchronously submitted KS job while preserving its completion
    /// signal, status, creator and exception handling. Restore HTTP metadata
    /// even if the nested KS program fails.
    pub(super) fn run_waited_job(
        &mut self,
        args: &[Value],
        receiver: Option<&Value>,
    ) -> Result<Option<Value>, Fault> {
        if self.scheduled_request || args.len() != 2 || args[1].number()? != -1.0 {
            return Ok(None);
        }
        if self.exchange_access.reserved {
            let job = self.scheduled_job.clone().ok_or("Missing reserved KS job")?;
            let id = args[0].number()?;
            if !matches!(job.borrow().get("idJob"), Some(Value::Number(v)) if *v == id) {
                return Err("The wait does not match the posted KS job".into());
            }
            return self.execute_joined_job(job);
        }
        if !self.document_write_allowed {
            return Ok(None);
        }
        let Some(Value::Object(queue)) = receiver else {
            return Ok(None);
        };
        // Use the same lock as the native queue's synchronized claim. A heavy
        // executor must not select the job while the owner joins it inline.
        let claim = self.synchronized_lock()?;
        shared_graph::refresh(queue)?;
        let Some(Value::Array(jobs)) = queue.borrow().get("aJobs").cloned() else {
            return Ok(None);
        };
        shared_graph::refresh(&jobs)?;
        let id = args[0].number()?;
        let job = jobs.borrow().values().find_map(|value| {
            let Value::Object(job) = value else { return None };
            let data = job.borrow();
            (matches!(data.get("idJob"), Some(Value::Number(n)) if *n == id)
                && matches!(data.get("sJobUrlName"), Some(Value::String(n)) if *n.borrow().as_str() == *"newJudAndHoliday")
                && data.get("nJobPagemode").is_some_and(|mode| mode.text() == "3"))
                .then(|| job.clone())
        });
        let Some(job) = job else { return Ok(None) };
        shared_graph::refresh(&job)?;
        let pending = self.get("MP_AT_JOB_STATE_PENDING")?.number()?;
        if !matches!(job.borrow().get("nJobState"), Some(Value::Number(n)) if *n == pending) {
            return Ok(None);
        }
        let (now, _, _) = super::super::scheduler::clock()?;
        if !self.scheduler.take_once(&format!("{}/~mp_at", self.path.trim_end_matches('/')), now) {
            // Its At invocation has already left the timer table. Let the
            // queued heavy executor finish it and use the native signal wait.
            return Ok(None);
        }
        self.assign_member(Value::Object(job.clone()), "nJobState".into(), self.get("MP_AT_JOB_STATE_EXECUTES")?)?;
        self.assign_member(Value::Object(job.clone()), "sJobStatus".into(), Value::String("выполняется".into()))?;
        drop(claim);
        self.execute_joined_job(job)
    }

    fn execute_joined_job(&mut self, job: Object) -> Result<Option<Value>, Fault> {
        let execute = job.borrow().get("_executeJob").cloned().ok_or("KS job has no executor")?;
        let mut fields = match self.get("Request")? {
            Value::ReadOnlyObject(fields) | Value::Object(fields) => fields.borrow().clone(),
            _ => return Err("KS job has no request context".into()),
        };
        let directory = match self.scopes[0].borrow().get("this").cloned() {
            Some(Value::Object(directory)) => directory,
            _ => return Err("KS job has no directory context".into()),
        };
        let saved_globals = self.scopes[0].borrow().clone();
        let saved_directory = directory.borrow().clone();
        if let Some((globals, _, properties)) = &self.request_baseline {
            *self.scopes[0].borrow_mut() = globals.clone();
            *directory.borrow_mut() = properties.clone();
        }
        fields.insert("protocol".into(), Value::Null);
        fields.insert("method".into(), Value::Null);
        let mutable_request = Value::Object(Rc::new(RefCell::new(fields)));
        self.scopes[0]
            .borrow_mut()
            .insert("Request".into(), mutable_request.clone());
        directory
            .borrow_mut()
            .insert("Request".into(), mutable_request);
        self.scheduled_request = true;
        let result = self.call_host(
            execute,
            vec![],
            Some(Value::Object(job)),
            "_executeJob".into(),
        );
        if let Err(error) = &result {
            if let Err(status_error) = self.fail_scheduled_job(&error.to_string()) {
                crate::runtime_logs::error("Joined At job", &status_error);
            }
        }
        self.scheduled_request = false;
        self.scheduled_job = None;
        self.exchange_access.reserved = false;
        *self.scopes[0].borrow_mut() = saved_globals;
        *directory.borrow_mut() = saved_directory;
        result?;
        Ok(Some(Value::Bool(false)))
    }
    /// Replica startup supplies functions and DB contexts. Its temporary queue
    /// is discarded before binding the owner's shared globals and timer table.
    /// HTTP job-control routes remain on the owner; At execution uses the heavy pool.
    pub fn with_replica_startup(mut self, replica: bool) -> Self {
        self.http_replica = replica;
        self.replica_startup = replica;
        self
    }
    pub fn make_http_replica(&mut self) {
        self.scheduler = Default::default();
        self.http_replica = true;
        self.replica_startup = false;
        if let Ok(Value::Object(queue)) = self.get("mp_g_JobsQueue") {
            if let Some(Value::Array(jobs)) = queue.borrow().get("aJobs").cloned() {
                jobs.borrow_mut().clear();
                jobs.borrow_mut()
                    .insert("length".into(), Value::numeric(0.0));
            }
        }
    }
    /// Fatal host faults intentionally bypass KS catch/finally. Keep the
    /// original queue's failed job visible instead of leaving it EXECUTES.
    /// Do not run arbitrary cleanup KS, retry, or report an export as successful.
    pub fn fail_scheduled_job(&mut self, message: &str) -> Result<(), String> {
        let Some(job) = self.scheduled_job.take() else { return Ok(()); };
        shared_graph::refresh(&job).map_err(|e| e.to_string())?;
        let running = self
            .get("MP_AT_JOB_STATE_EXECUTES")
            .map_err(|e| e.to_string())?
            .number()
            .map_err(|e| e.to_string())?;
        let crashed = self
            .get("MP_AT_JOB_STATE_CRASHED")
            .map_err(|e| e.to_string())?;
        let ended = Value::Date(super::super::date::Date::now()?.handle());
        if !matches!(job.borrow().get("nJobState"), Some(Value::Number(state)) if *state == running) {
            return Ok(());
        }
        let mutation = shared_graph::Mutation::begin(Some(&job), None).map_err(|e| e.to_string())?;
        {
            let mut fields = job.borrow_mut();
            fields.insert("nJobState".into(), crashed);
            fields.insert("sJobException".into(), Value::String(message.into()));
            fields.insert("sJobStatus".into(), Value::String(format!("ошибка исполнения ({message})").into()));
            fields.insert("dtJobEnded".into(), ended);
        }
        mutation.finish(Ok(())).map_err(|e| e.to_string())?;
        if let Some(Value::Signal(signal)) = job.borrow().get("sigJobEnded") {
            signal.switch(true)?;
        }
        Ok(())
    }
    pub fn response_headers(&self, empty_body: bool) -> Result<(u16, Vec<(String, String)>), String> {
        let fields = self.http_output.borrow();
        let code = match fields.get("Code") {
            // A successful status or history callback produces no document. Only use
            // the implicit 204 when KS did not supply a status or a body.
            None if empty_body && (self.receipt_target.is_some() || self.history_callback) => 204,
            None => 200,
            Some(Value::Number(n)) if n.fract() == 0.0 && *n >= 100.0 && *n <= 599.0 => n.as_f64() as u16,
            _ => return Err("invalid HTTP response code".into()),
        };
        let mut headers = Vec::new();
        for (name, value) in fields.iter().filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "Code" | "CharSet" | "Escape" | "escapeStr" | "\0buffering"
            )
        }) {
            let value = value.text();
            let name = if name.eq_ignore_ascii_case("Content_Type") {
                "Content-Type"
            } else {
                name.as_str()
            };
            if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || value.chars().any(char::is_control)
            {
                return Err("invalid HTTP response header".into());
            }
            if matches!(
                name.to_ascii_lowercase().as_str(),
                "content-length" | "transfer-encoding" | "connection"
            ) {
                return Err("transport header cannot be set by KS".into());
            }
            headers.push((name.to_owned(), value));
        }
        Ok((code, headers))
    }
}
