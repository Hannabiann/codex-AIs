//! Host objects for one HTTP request after the HTTP and catalog access checks.
use super::*;

fn object(fields: HashMap<String, Value>) -> Value {
    Value::ReadOnlyObject(Rc::new(RefCell::new(fields)))
}

// The authentication callback and the selected directory see the same
// connection metadata. The callback receives the KS-encoded Basic header.
pub(super) fn request_fields(
    request: &crate::server::RequestContext,
    directory: &str,
    scheduled: bool,
    authorization: Option<&str>,
) -> HashMap<String, Value> {
    let (url, query) = request.target.split_once('?').unwrap_or((&request.target, ""));
    let prefix = directory.trim_end_matches('/');
    let mut fields = HashMap::from([
        ("\0typename".into(), Value::String("Request".into())),
        ("URI".into(), Value::String(request.target.clone().into())),
        ("URL".into(), Value::String(if scheduled { prefix } else { url }.into())),
        ("QueryArgs".into(), Value::String(query.into())),
        ("Path".into(), Value::String(url.strip_prefix(prefix).unwrap_or("").into())),
        ("nPath".into(), Value::numeric(url.bytes().filter(|c| *c == b'/').count() as f64 - 2.0)),
    ]);
    for (key, value, default) in [
        ("protocol", request.protocol.as_str(), "HTTP/1.1"),
        ("method", request.method.as_str(), "GET"),
    ] {
        fields.insert(key.into(), if scheduled { Value::Null } else {
            Value::String(if value.is_empty() { default } else { value }.into())
        });
    }
    if !scheduled {
        if let Some(ip) = request.client_ip {
            fields.insert("ip".into(), inet_addr::Addresses::value(vec![ip], ip.to_string()));
        }
        if let Some(header) = authorization {
            fields.insert("AUTHORIZATION".into(), Value::String(header.into()));
        }
        for (name, value) in &request.script_headers {
            fields.entry(name.clone()).or_insert_with(|| Value::String(value.clone().into()));
        }
    }
    fields
}
fn directory_properties(dir: &crate::db::VirtualDir, fields: &mut HashMap<String, Value>) {
    let kind = if matches!(dir.kind, 3 | 5) { "BaseVirtualDir" } else { "VirtualDir" };
    fields.insert("\0catalog".into(), Value::String(dir.path.clone().into()));
    fields.insert("\0typename".into(), Value::String(kind.into()));
    let mut auth = config(&dir.auth);
    if let Some(access) = &dir.access {
        auth.entry("Access".into()).or_insert_with(|| Value::String(access.clone().into()));
    }
    auth.insert("\0typename".into(), Value::String("AuthParam".into()));
    auth.insert("\0catalog".into(), Value::String(format!("auth:{}",dir.path).into()));
    fields.insert("AuthParam".into(), object(auth));
    let mut extended = config(&dir.extended);
    extended.insert("\0catalog".into(), Value::String(format!("config:{}",dir.path).into()));
    extended.insert("\0typename".into(), Value::String("ExtendedConfig".into()));
    fields.insert("Config".into(), object(extended));
}

pub(super) fn callback_directory(dir: &crate::db::VirtualDir, globals: Object) -> Value {
    let mut fields = config(&dir.properties);
    directory_properties(dir, &mut fields);
    fields.insert("Path".into(), Value::String(dir.path.clone().into()));
    fields.insert("Globals".into(), Value::Object(globals));
    object(fields)
}

// A KS function may construct a class with the same name as a native host.
// Only the directory descriptor supplied by the HTTP layer has this role.
pub(super) fn directory_type(o: &Object) -> Option<&'static str> {
    let fields = o.borrow();
    if fields.contains_key("\0constructor") { return None; }
    let Value::String(name) = fields.get("\0typename")? else { return None };
    let name = name.borrow();
    match name.as_str() {
        "VirtualDir" => Some("VirtualDir"),
        "BaseVirtualDir" => Some("BaseVirtualDir"),
        _ => None,
    }
}
pub(super) fn host_object(value: &Value) -> bool {
    match value {
        Value::Database(_) | Value::Application(_) => true,
        Value::Object(o) | Value::ReadOnlyObject(o) => {
            directory_type(o).is_some() || o.borrow().contains_key("\0globals")
                || matches!(o.borrow().get("\0typename"), Some(Value::String(n)) if matches!(n.borrow().as_str(),"Request"|"ExtendedConfig"|"AuthParam"|"Connection"))
        }
        _ => false,
    }
}

/// Capture the selected URL job once, before its script gets control.
/// Keep the item itself for the queue's status and signal.
pub(super) struct ScheduledJob {
    item: Object,
    url: Option<u32>,
    name: String,
    mode: String,
    creator: Option<u32>,
}

#[derive(Default)]
pub(super) struct JobAccess {
    pub write: bool,
    pub export: bool,
    pub transfer: bool,
}

impl Runtime<'_> {
    // Paths exposes numeric slots, not Array methods or a length property.
    // Resolve live catalogs at lookup time so they cannot create a strong
    // cycle through Application or retain an earlier HTTP connection.
    pub(super) fn path_at(&self, paths: &Object, key: &str) -> Result<Value, Fault> {
        let Some(value) = paths.borrow().get(key).cloned() else { return Ok(Value::Null) };
        let Value::ReadOnlyObject(o) = &value else { return Ok(value) };
        let Some(path) = o.borrow().get("Path").map(Value::text) else { return Ok(value) };
        if path.eq_ignore_ascii_case(&self.path) {
            if let Some((_, directory, _)) = &self.request_baseline {
                return Ok(Value::Object(directory.clone()));
            }
            if let Some(directory) = self.scopes[0].borrow().get("this") {
                return Ok(directory.clone());
            }
        }
        if let Some(Value::Application(app)) = self.scopes[0].borrow().get("Application") {
            for view in app.borrow().values() {
                if let Value::ReadOnlyObject(dir) = view {
                    if directory_type(dir).is_some()
                        && dir.borrow().get("Path").is_some_and(|p| p.text().eq_ignore_ascii_case(&path))
                    {
                        return Ok(view.clone());
                    }
                }
            }
        }
        Ok(value)
    }

    // Globals resolves the startup namespace, not the active form, its
    // parameters or the current stack frame. Only a local view can resolve
    // persisted globals. A remote view carries its own exports.
    pub(super) fn global_property(&self, object: &Object, key: &str) -> Result<Option<Value>, Fault> {
        if key.starts_with('\0') || matches!(key, "this" | "socket" | "Request") { return Ok(None); }
        if let Some(value) = object.borrow().get(key) { return Ok(Some(value.clone())); }
        if key == "Application" {
            return Ok(self.scopes[0].borrow().get(key).cloned());
        }
        if object.borrow().get("\0globals").is_some_and(Value::truth) {
            if self.shared_globals.shadows.contains(key) {
                if let Some(db @ Value::Database(_)) = self.scopes[0].borrow().get(key) {
                    return Ok(Some(db.clone()));
                }
            }
            if let Some((baseline, _, _)) = &self.request_baseline {
                if let Some(v) = baseline.get(key) {
                    return Ok(Some(self.shared_globals.get(key)?.unwrap_or_else(||v.clone())));
                }
            }
        }
        if key == "Math" { return Ok(Some(Value::Native(key.into()))); }
        if key == "DriverManager" {
            return Ok(Some(Value::Host(super::super::host::Handle::Manager)));
        }
        if key == "RegistryRoot" {
            return Ok(self.scopes[0].borrow().get(key).cloned());
        }
        self.classes.global(key)
    }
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
    fn valid_find_objects_client_flag(value: &Value) -> bool {
        match value {
            // Older KS libraries pass the optional client flag as a numeric
            // 0/1 value, while newer ones pass a Boolean.  Both are the same
            // host contract.  Do not accept arbitrary numbers because that
            // would hide a malformed call and change the native error path.
            Value::Null | Value::Bool(_) => true,
            Value::Number(number) => match number {
                Number::Integer(value) => matches!(value, 0 | 1),
                Number::Real(value) => value.is_finite() && (*value == 0.0 || *value == 1.0),
            },
            _ => false,
        }
    }

    fn validate_find_objects_arguments(values: &[Value]) -> Result<(), Fault> {
        if values.len() > 3
            || values.iter().take(2).any(|value| !matches!(value, Value::Null))
            || values
                .get(2)
                .is_some_and(|value| !Self::valid_find_objects_client_flag(value))
        {
            return Err("GetFindObjects optional arguments not implemented".into());
        }
        Ok(())
    }

    pub(super) fn get_find_objects(&mut self, values: &[Value]) -> Result<Value, Fault> {
        Self::validate_find_objects_arguments(values)?;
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
            && crate::ks_policy::fast_paths_enabled();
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
        self.request_parameters.insert(name);
        Ok(())
    }
    pub(crate) fn with_http_paths(mut self, dirs: &[crate::db::VirtualDir], names: shared_state::CatalogNames) -> Self {
        self.catalog_names = names;
        if let Some(dir) = dirs.iter().find(|d| d.path == self.path) {
            if let Value::Object(this) = &self.scopes[0].borrow()["this"] {
                directory_properties(dir, &mut this.borrow_mut());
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
        let paths = Value::Paths(Rc::new(RefCell::new(ordered.into_iter().enumerate().map(|(i,dir)| {
            let mut fields = config(&dir.properties);
            directory_properties(dir, &mut fields);
            if !matches!(dir.kind, 3 | 5) {
                return (i.to_string(), object(fields));
            }
            fields.insert(
                "\0mapped".into(),
                Value::String(dir.mapped_to.clone().into()),
            );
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
            (i.to_string(), object(fields))
        }).collect())));
        if let Some(Value::Application(app)) = self.scopes[0].borrow().get("Application") {
            app.borrow_mut().insert("Paths".into(), paths);
        }
        self
    }
    // Native List(area, Application.Paths[i]) searches the selected directory,
    // not the caller's database. An admin lookup must not run the other KS
    // startup or share the other executor's database handle.
    pub(super) fn path_base(&self, dir: &Object) -> Result<Option<Value>, Fault> {
        if directory_type(dir) == Some("BaseVirtualDir") {
            if let Some(base @ Value::Database(_)) = dir.borrow().get("Base") {
                return Ok(Some(base.clone()));
            }
        }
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
        let Some(Value::Paths(paths)) = app.borrow().get("Paths").cloned() else {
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
    pub(crate) fn begin_request(&mut self, request: &crate::server::RequestContext, identity: Option<RequestIdentity>)
        -> Result<Option<(u16, &'static str)>, String> {
        self.preview_request = crate::deletion_preview::Request::parse(request, &self.path);
        self.begin_connection(request, false, identity)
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
            None,
        ).map(|_| ())
    }
    fn begin_connection(
        &mut self,
        request: &crate::server::RequestContext,
        scheduled: bool,
        identity: Option<RequestIdentity>,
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
        let query_fields = crate::http_form::arguments(&request.target, &self.path)?;
        let parameters = crate::http_form::connection_values(&query_fields, &request.form)?;
        let participant_mode = parameters.iter().find(|(key, _)| key.eq_ignore_ascii_case("mode"))
            .map_or("", |(_, value)| value.as_str());
        // Native registration reserves a case and its number while opening the
        // form; subsequent POSTs attach parties and complete the registration.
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
            path, command, &request.method, request.user.is_some(), scheduled,
        );
        self.exchange_access.request = !scheduled && request.user.is_some()
            && request.method == "POST" && matches!(path, "/20a" | "/20a/")
            && command.eq_ignore_ascii_case("senddocs");
        // A manual transfer posts its own URL job then waits synchronously.
        // Only the job object submitted by this POST may inherit that access.
        if self.exchange_access.request {
            self.exchange_access.join_mode = match participant_mode {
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
                || self.exchange_access.request && matches!(participant_mode, "2" | "5" | "10" | "15")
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
                            && matches!(participant_mode, "2" | "4" | "6")
                        || request.method == "POST" && command == "anshlag"
                        // Saving the electronic execution document persists its
                        // XML, attachment streams and digests in the same record.
                        || request.method == "POST" && command == "regElectroExecDoc"
                            && participant_mode == "2"
                        // Printing a case label stores its barcode and subject.
                        // Selecting a case/template and barcode-only export do not.
                        || request.method == "POST" && command.eq_ignore_ascii_case("sticker")
                            && matches!(participant_mode, "3" | "sticker_print")
                        || request.method == "POST" && matches!(command, "makeVacation" | "regassessors")
                        // The original assessor form removes a period by AJAX GET.
                        || command == "regassessors" && request.method == "GET" && participant_mode == "5")
                || matches!(path, "/20a" | "/20a/") && command == "commonajaxpm"
                    && matches!(participant_mode, "11"|"12"|"14"|"27"|"34"));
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
        // Only the directory supplied by the host is writable, never the
        // Connection populated from query, form or upload fields. An existing
        // migration runs while opening its page and has a separate write grant.
        if !scheduled && request.user.is_some() && (request.method == "POST"
            || request.method == "GET" && self.document_write_allowed
                && command.eq_ignore_ascii_case("infSystem")) {
            shared_graph::refresh(&path_object).map_err(|e| e.to_string())?;
            self.path_state = Some(path_settings::snapshot(&path_object));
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
        self.http_committed = None;
        self.script_failed = false;
        self.http_output.borrow_mut().clear();
        let listener_globals = object(HashMap::from([
            ("\0globals".into(), Value::Bool(true)),
            ("\0catalog".into(), Value::String(format!("globals:{}", self.path).into())),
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
        for name in self.request_parameters.drain() {
            dir.borrow_mut().remove(&name);
        }
        dir.borrow_mut().remove("mode");
        self.archive_access.restrict_to_submission(&query_fields, &request.form);
        if self.maintenance_allowed && query_fields.iter().chain(&request.form)
            .any(|(name, v)| name.eq_ignore_ascii_case("trecov") && !matches!(v.trim(), "" | "0")) {
            return Err("Восстановление повреждённых записей средствами Repair пока не поддерживается. Доступна проверка чтения.".into());
        }
        self.document_write_allowed |= !scheduled
            && request.editor_write_allowed(path, command, &query_fields);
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
        // Bind the checked payload's real area before KS evaluates write
        // permissions. A missing (or forged) hidden field cannot grant access.
        // Executable objects use the separate code-import permission.
        let mut classic = None;
        if crate::vm::kod_restore::classic_save(request) {
            let upload = request.uploads.iter().find(|u| u.name == "filekod")
                .ok_or("Missing KOD file")?;
            let (area, data) = crate::vm::kod_restore::prepare_classic(&upload.data)?;
            let params = || query_fields.iter().chain(&request.form);
            if params().any(|(key, val)| key.eq_ignore_ascii_case("fser") && !val.is_empty()) {
                let mut declared = params().filter(|(key, _)| key.eq_ignore_ascii_case("area"));
                let supplied = declared.next();
                if declared.next().is_some()
                    || supplied.is_some_and(|(key, val)| key != "area" || val.trim().parse::<u16>().ok() != Some(area))
                    || request.uploads.iter().any(|u| u.name.eq_ignore_ascii_case("area")) {
                    return Err("Область в запросе не совпадает с содержимым .kod".into());
                }
                if supplied.is_none() && !matches!(area, 900 | 901 | 1002 | 1010) {
                    self.bind_request_parameter(&dir, "area", Value::String(area.to_string().into()))?;
                }
            }
            classic = Some(data);
        }
        // Validate every original name before case folding. A second spelling
        // cannot hide a reserved key or shadow a binary stream.
        for (key, _) in query_fields.iter().chain(&request.form) {
            self.check_request_key(key)?;
            if request.uploads.iter().any(|u| u.name.eq_ignore_ascii_case(key)) {
                return Err("repeated upload field".into());
            }
        }
        for (key, value) in parameters {
            self.bind_request_parameter(&dir, &key, Value::String(value.into()))?;
        }
        for upload in &request.uploads {
            self.check_request_key(&upload.name)?;
            let bytes = if upload.name == "filekod" {
                classic.as_deref().unwrap_or(&upload.data)
            } else { &upload.data };
            let value = InputStream::value(bytes);
            self.bind_request_parameter(&dir, &upload.name, value)?;
        }
        // For ordinary URL encoded POSTs the connection exposes the original
        // byte string as INPUT in addition to the decoded lower-case fields.
        // Binary streams, uploads and credentials must not be reflected in
        // PackingVars (often used to build navigation links).
        if request.method == "POST" && request.uploads.is_empty()
            && (request.body.is_empty() || !request.form.is_empty())
            && !request.form.iter().any(|(name,_)| name.contains('%') || error_diagnostics::secret(name)
                || name.to_ascii_lowercase().contains("pass"))
            && request.script_headers.iter().any(|(key,value)| key == "CONTENT_TYPE" &&
                value.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/x-www-form-urlencoded"))
        {
            dir.borrow_mut().insert("INPUT".into(), Value::String(crate::db::decode(&request.body).into()));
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
        let (user, login) = match identity {
            Some(identity) => self.install_identity(identity, &path_object)?,
            None => (Value::Null, Value::Null),
        };
        let mut fields = request_fields(request, &self.path, scheduled, request.authorization.as_deref());
        fields.insert("User".into(), user);
        fields.insert("user".into(), login);
        if !scheduled {
            fields.insert("AuthOK".into(), Value::Bool(request.user.is_some()));
        }
        fields.insert("PathObject".into(), Value::Object(path_object));
        // mp_jobs changes URI and User while dispatching a queued job. HTTP
        // request metadata stays read-only and cannot impersonate this context.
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
        self.clear_identity();
        self.registry_write_allowed = false;
        self.path_state = None;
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
        self.string_patterns = Default::default();
        #[cfg(windows)]
        self.last_log.get_mut().take();
        self.temp_commands.get_mut().clear();
        self.document_write_allowed = false;
        self.history_callback = false;
        self.defer_topic_filters = false;
        self.receipt_target = None;
        self.letter_attachment = None;
        self.bras_export_allowed = false;
        self.export_stage.get_mut().clear();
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
        self.closure_cells
            .borrow_mut()
            .retain(|cell| cell.strong_count() > 0);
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
        self.http_committed = None;
        self.script_failed = false;
        self.release_unused_databases();
    }
    /// Bind permissions to the selected queue item and its actual script,
    /// not to the global principal which KS can reassign for a nested call.
    pub(super) fn job_access(&self, oid: u32, script: &str) -> JobAccess {
        let mut access = JobAccess::default();
        let Some(job) = &self.scheduled_job else { return access; };
        if self.path.trim_end_matches('/') != "/20a" || job.url != Some(oid)
            || !job.name.eq_ignore_ascii_case(script) {
            return access;
        }
        let mode = job.mode.as_str();
        match script.to_ascii_lowercase().as_str() {
            "newjudandholiday" => access.write = mode == "3" && job.creator.is_some(),
            "regletters" => access.write = matches!(mode, "3" | "5" | "7") && job.creator.is_some(),
            "senddocs" => {
                access.transfer = job.creator.is_some() && self.exchange_access.request
                    && self.exchange_access.join_mode == Some(mode);
                access.write = access.transfer;
            }
            "~senddocsauto" | "~senddocsautoget" => access.transfer = true,
            "gixport" => access.export = mode == "1",
            "~brasexchangetasks" => access.export = mode == "export",
            _ => (),
        }
        access
    }

    /// A transfer is authorized by its originating authenticated POST.
    /// Record the permission on the actual shared object while the submitter
    /// still owns the queue lock. Do not claim the job or change its state.
    pub(super) fn authorize_exchange_submission(&self) -> Result<(), Fault> {
        let Some(mode) = self.exchange_access.join_mode else { return Ok(()); };
        if !self.exchange_access.request || self.scheduled_request { return Ok(()); }
        let Value::Object(queue) = self.get("mp_g_JobsQueue")? else { return Ok(()); };
        shared_graph::refresh(&queue)?;
        let Some(Value::Array(jobs)) = queue.borrow().get("aJobs").cloned() else { return Ok(()); };
        shared_graph::refresh(&jobs)?;
        let job = {
            let entries = jobs.borrow();
            let Some(Value::Number(n)) = entries.get("length") else { return Ok(()); };
            let Some(index) = (n.as_f64() as usize).checked_sub(1) else { return Ok(()); };
            let Some(Value::Object(job)) = entries.get(&index.to_string()) else { return Ok(()); };
            job.clone()
        };
        shared_graph::refresh(&job)?;
        let fields = job.borrow();
        let (Some(Value::Number(id)), Some(Value::Number(creator)), Some(Value::Number(next))) =
            (fields.get("idJob"), fields.get("oidJobCreator"), queue.borrow().get("nNextId").cloned())
            else { return Ok(()); };
        if id.as_f64() + 1.0 == next.as_f64() && *creator > 0.0
            && matches!(fields.get("nJobState"), Some(Value::Number(state)) if *state == self.get("MP_AT_JOB_STATE_PENDING")?.number()?)
            && matches!(fields.get("sJobUrlName"), Some(Value::String(s)) if s.borrow().eq_ignore_ascii_case("senddocs"))
            && fields.get("nJobPagemode").is_some_and(|value| value.text() == mode)
        {
            shared_graph::grant_exchange(&job, mode, id.as_f64() as i64, creator.as_f64() as i64)?;
        }
        Ok(())
    }

    pub(super) fn observe_queue_item(&mut self, job: &Object) -> Result<(), Fault> {
        if !matches!(job.borrow().get("sigJobEnded"), Some(Value::Signal(_))) {
            return Ok(());
        }
        shared_graph::refresh(job)?;
        let fields = job.borrow();
        if !matches!(fields.get("nJobState"), Some(Value::Number(n)) if *n == self.get("MP_AT_JOB_STATE_EXECUTES")?.number()?) {
            return Ok(());
        }
        drop(fields);
        // A local object with fields resembling a job is not a queue item.
        let Value::Object(queue) = self.get("mp_g_JobsQueue")? else { return Ok(()) };
        shared_graph::refresh(&queue)?;
        let Some(Value::Array(jobs)) = queue.borrow().get("aJobs").cloned() else { return Ok(()) };
        shared_graph::refresh(&jobs)?;
        if !jobs.borrow().values().any(|v| matches!(v, Value::Object(o) if Rc::ptr_eq(o, job))) {
            return Ok(());
        }
        let fields = job.borrow();
        let identifier = |key: &str| {
            let Value::Number(n) = fields.get(key)? else { return None; };
            u32::try_from(n.integer()?).ok().filter(|n| *n != 0)
        };
        self.scheduled_job = Some(ScheduledJob {
            item: job.clone(),
            url: identifier("oidJobUrl"),
            name: fields.get("sJobUrlName").map(Value::text).unwrap_or_default(),
            mode: fields.get("nJobPagemode").map(Value::text).unwrap_or_default(),
            creator: identifier("oidJobCreator"),
        });
        if let Some((mode, id, creator)) = shared_graph::take_exchange_grant(job)? {
            if matches!(fields.get("idJob"), Some(Value::Number(n)) if *n == id as f64)
                && matches!(fields.get("oidJobCreator"), Some(Value::Number(n)) if *n == creator as f64)
                && matches!(fields.get("sJobUrlName"), Some(Value::String(s)) if s.borrow().eq_ignore_ascii_case("senddocs"))
                && fields.get("nJobPagemode").is_some_and(|value| value.text() == mode)
            {
                self.exchange_access.request = true;
                self.exchange_access.join_mode = Some(mode);
            }
        }
        Ok(())
    }

    /// Only the owner publishes timers. If a non-transferable host resource
    /// requires local startup, its temporary scheduler remains isolated.
    pub fn with_replica_startup(mut self, replica: bool) -> Self {
        self.http_replica = replica;
        self.replica_startup = replica;
        self
    }
    /// Fatal host faults intentionally bypass KS catch/finally. Keep the
    /// original queue's failed job visible instead of leaving it EXECUTES.
    /// Do not run arbitrary cleanup KS, retry, or report an export as successful.
    pub fn fail_scheduled_job(&mut self, message: &str) -> Result<(), String> {
        let Some(ScheduledJob { item: job, .. }) = self.scheduled_job.take() else { return Ok(()); };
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
    /// StopBuffMode commits a response when an explicit MIME type is
    /// available. A later assignment to Code cannot change the wire status.
    /// Buffering the bytes locally still permits safe transaction rollback.
    pub(super) fn commit_output_headers(&mut self) -> Result<(), Fault> {
        if self.http_committed.is_none() && !self.scheduled_request
            && self.http_output.borrow().keys().any(|k| k.eq_ignore_ascii_case("Content-Type"))
        {
            self.http_committed = Some(self.response_headers(false)?);
        }
        Ok(())
    }

    pub(crate) fn failed_output_status(&self) -> bool {
        self.http_output.borrow().get("Code").is_some_and(|value| {
            !matches!(value, Value::Number(n) if n.fract() == 0.0 && *n >= 100.0 && *n < 400.0)
        })
    }

    /// Called only after aborting the request and recording the exception.
    /// Host failures, cancellation, binary files and active streams are not
    /// script-generated error pages. Never return an incomplete download.
    pub(crate) fn script_error_page(&mut self) -> Option<(Vec<u8>, u16, Vec<(String, String)>)> {
        if !self.script_failed || self.binary_output.is_some() || self.scheduled_request
            || self.http_stream.as_ref().is_some_and(|s| s.started()) || crate::execution::cancelled()
        {
            return None;
        }
        let (code, mut headers) = self.response_headers(false).ok()?;
        if headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("Content-Disposition")
            || k.eq_ignore_ascii_case("Content-Type") && !v.is_empty()
                && !v.trim().to_ascii_lowercase().starts_with("text/"))
        {
            return None;
        }
        let code = if self.http_committed.is_some() { code } else { 500 };
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("Content-Type")) {
            headers.push(("Content-Type".into(), "text/html".into()));
        }
        let text = std::mem::take(&mut self.output);
        let (bytes, _, invalid) = encoding_rs::WINDOWS_1251.encode(&text);
        if invalid { return None; }
        let mut body = bytes.into_owned();
        self.complete_error_body(code, &mut body, &mut headers);
        Some((body, code, headers))
    }

    pub(crate) fn complete_error_body(
        &self, code: u16, body: &mut Vec<u8>, headers: &mut Vec<(String, String)>,
    ) {
        if body.is_empty() && code >= 400 && self.http_committed.is_none()
            && !self.http_stream.as_ref().is_some_and(|s| s.started())
        {
            *body = crate::server::empty_error_body(code);
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Type"));
            headers.push(("Content-Type".into(), "text/html".into()));
        }
    }

    pub fn response_headers(&self, empty_body: bool) -> Result<(u16, Vec<(String, String)>), String> {
        if let Some(headers) = &self.http_committed {
            return Ok(headers.clone());
        }
        let fields = self.http_output.borrow();
        let code = match fields.get("Code") {
            None => 200,
            Some(Value::Number(n)) if n.fract() == 0.0 && *n >= 100.0 && *n <= 599.0 => n.as_f64() as u16,
            _ => return Err("invalid HTTP response code".into()),
        };
        // No Content is determined after rendering, independent of the KS
        // method. A completed stream can have an empty trailing buffer.
        let streamed = self.http_stream.as_ref().is_some_and(|s| s.started());
        let code = if code == 200 && empty_body && !streamed { 204 } else { code };
        let mut headers = Vec::new();
        for (name, value) in fields.iter().filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "Code" | "CharSet" | "Escape" | "escapeStr"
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
            if name.eq_ignore_ascii_case("Content-Type") && value.is_empty() {
                headers.push(("Content-Type".to_owned(), "text/html".to_owned()));
            } else {
                headers.push((name.to_owned(), value));
            }
        }
        Ok((code, headers))
    }
}

#[cfg(test)]
mod find_objects_argument_tests {
    use super::{Runtime, Value};

    #[test]
    fn accepts_boolean_and_numeric_client_flags() {
        for value in [
            Value::Null,
            Value::Bool(false),
            Value::Bool(true),
            Value::integer(0),
            Value::integer(1),
            Value::real(0.0),
            Value::real(1.0),
        ] {
            assert!(Runtime::valid_find_objects_client_flag(&value));
        }
    }

    #[test]
    fn rejects_non_boolean_numeric_flags_and_non_null_filters() {
        assert!(!Runtime::valid_find_objects_client_flag(&Value::integer(2)));
        assert!(!Runtime::valid_find_objects_client_flag(&Value::String("1".into())));
        assert!(Runtime::validate_find_objects_arguments(&[
            Value::Null,
            Value::Null,
            Value::integer(1),
        ])
        .is_ok());
        assert!(Runtime::validate_find_objects_arguments(&[
            Value::String("filter".into()),
            Value::Null,
            Value::integer(1),
        ])
        .is_err());
        assert!(Runtime::validate_find_objects_arguments(&[
            Value::Null,
            Value::Null,
            Value::integer(2),
        ])
        .is_err());
    }
}
