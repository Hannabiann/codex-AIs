//! Invoke the authentication catalog before binding any URL or form fields.
//! The HTTP principal is authoritative for server permissions. The KS user
//! and its constructor, methods and optional fields belong to the script.
use super::*;

pub(crate) struct RequestIdentity {
    user: Value,
    login: Value,
    directory: Object,
    exports: Vec<(String, Value)>,
    globals: HashMap<String, Value>,
    aliases: Vec<String>,
    volumes: Vec<crate::ks::database::Volume>,
}

struct Checked {
    fields: Object,
    assigned: Object,
    app: Object,
    directory: Object,
    status: u16,
}

impl Runtime<'_> {
    /// A scheduler callback has no credentials, client headers or HTTP user.
    /// The native timer dispatch consults the callback's output status, not
    /// the HTTP login object. Never turn that result into a user identity.
    pub(crate) fn check_timer_access(
        &mut self,
        target: &crate::db::VirtualDir,
        uri: &str,
    ) -> Result<u16, String> {
        let request = crate::server::RequestContext {
            target: uri.into(),
            ..Default::default()
        };
        Ok(self
            .call_authentication(target, &request, true, None)?
            .status)
    }

    fn call_authentication(
        &mut self,
        target: &crate::db::VirtualDir,
        request: &crate::server::RequestContext,
        scheduled: bool,
        header: Option<&str>,
    ) -> Result<Checked, String> {
        let Value::Application(app) = self.get("Application").map_err(|e| e.to_string())? else {
            return Err("Authentication application missing".into());
        };
        let Some(Value::Object(directory)) = app.borrow().get("CheckUser").cloned() else {
            return Err("Authentication entry point missing".into());
        };
        let Some(Value::Function(check)) = Self::property(&directory, "CheckUser")
            .map_err(|_| "Cannot read authentication entry point")?
        else {
            return Err("Authentication callback missing".into());
        };
        let assigned = Rc::new(RefCell::new(HashMap::new()));
        let path = web_request::callback_directory(target, assigned.clone());
        let mut fields = web_request::request_fields(request, &target.path, scheduled, header);
        fields.insert("PathObject".into(), path);
        let fields = Rc::new(RefCell::new(fields));
        let connection = Value::Object(Rc::new(RefCell::new(HashMap::from([
            ("\0typename".into(), Value::String("Connection".into())),
            ("Request".into(), Value::Object(fields.clone())),
        ]))));

        // An implicit assignment in CheckUser must not publish credentials or
        // scratch variables into the application or another executor's globals.
        // Keep decoded values out of fault reports, including handled faults.
        let saved = self.scopes[0].borrow().clone();
        self.authenticating = true;
        let previous_steps = std::mem::take(&mut self.steps);
        let result = self.invoke_bound_values(
            check,
            &[connection],
            Some(Value::Object(directory.clone())),
            "CheckUser".into(),
        );
        self.steps = previous_steps;
        self.authenticating = false;
        *self.scopes[0].borrow_mut() = saved;
        fields.borrow_mut().remove("AUTHORIZATION");
        fields.borrow_mut().remove("COOKIE");
        let status = match self.http_output.borrow().get("Code") {
            None | Some(Value::Null) => 0,
            Some(Value::Number(n)) if n.fract() == 0.0 && *n >= 0.0 && *n <= 599.0 => {
                n.as_f64() as u16
            }
            _ => 500,
        };
        self.http_output.borrow_mut().clear();
        self.output.clear();
        self.binary_output = None;
        self.end_request();
        if let Err(fault) = result {
            crate::execution::check()?;
            return Err(match fault {
                Fault::Script(Value::ApiException(code, _)) => {
                    format!("CheckUser: KS error {code}")
                }
                _ => "Authentication catalog execution failed".into(),
            });
        }
        Ok(Checked {
            fields,
            assigned,
            app,
            directory,
            status,
        })
    }

    pub(crate) fn check_identity(
        &mut self,
        target: &crate::db::VirtualDir,
        request: &crate::server::RequestContext,
    ) -> Result<Option<RequestIdentity>, String> {
        let principal = request.user.as_ref().ok_or("HTTP principal missing")?;
        let Some(credentials) = request
            .authorization
            .as_deref()
            .and_then(crate::auth::script_credentials)
        else {
            return Ok(None);
        };
        let header = format!("Basic {}", base64::encode(&credentials)?);
        let Checked {
            fields,
            assigned,
            app,
            directory,
            ..
        } = self.call_authentication(target, request, false, Some(&header))?;
        let mut fields = fields.borrow_mut();
        if !fields.get("AuthOK").is_some_and(Value::truth) {
            return Ok(None);
        }
        let login = fields.remove("user").unwrap_or(Value::Null);
        let user = fields.remove("User").unwrap_or(Value::Null);
        match (&login, &user) {
            (Value::String(s), Value::Object(instance))
                if s.borrow().as_str() == principal.login =>
            {
                if instance
                    .borrow()
                    .get("LogID")
                    .is_some_and(|v| v.number().ok() != Some(principal.oid as f64))
                {
                    return Ok(None);
                }
            }
            // Type 0 may confirm access without constructing a KS user.
            // The HTTP principal and its ACL have already been checked.
            (Value::Null, Value::Null)
                if matches!(
                    target.auth.get("Type"),
                    Some(crate::db::ConfigValue::Integer(0))
                ) || matches!(target.auth.get("Type"), Some(crate::db::ConfigValue::Text(v)) if v == "0") =>
                {}
            _ => return Ok(None),
        }
        // Only publish database aliases actually assigned by CheckUser. Never
        // propagate scratch variables, decoded credentials or an alien scope.
        let aliases = assigned
            .borrow()
            .iter()
            .filter_map(|(name, value)| {
                if name.starts_with('\0') {
                    return None;
                }
                match value {
                    Value::Database(db) if Self::db_scope(db).ok() == Some(0) => Some(name.clone()),
                    _ => None,
                }
            })
            .collect();
        let volumes = self
            .dbhost
            .as_ref()
            .ok_or("Authentication database missing")?
            .borrow()
            .volumes(0)?;
        // The configured catalog registers callbacks and aliases on
        // Application during startup. Never copy another connection's state.
        let exports: Vec<_> = app
            .borrow()
            .iter()
            .filter(|(k, v)| {
                !k.starts_with('\0')
                    && !matches!(k.as_str(), "CurrentUsers" | "Paths")
                    && matches!(v, Value::Object(_) | Value::Function(_))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (_, value) in &exports {
            if let Value::Object(o) = value {
                shared_graph::refresh(o)
                    .map_err(|_| "Authentication catalog export unavailable")?;
            }
        }
        let globals = self.scopes[0]
            .borrow()
            .iter()
            .filter(|(name, value)| !name.starts_with('\0') && matches!(value, Value::Function(_)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(Some(RequestIdentity {
            user,
            login,
            directory,
            exports,
            globals,
            aliases,
            volumes,
        }))
    }

    // Only descriptors cross between database contexts. Numeric scope 0 in
    // the authentication catalog is not scope 0 in a document catalog.
    pub(super) fn install_identity(
        &mut self,
        identity: RequestIdentity,
        path: &Object,
    ) -> Result<(Value, Value), String> {
        let RequestIdentity {
            user,
            login,
            directory,
            exports,
            mut globals,
            aliases,
            volumes,
        } = identity;
        let same_catalog = Rc::ptr_eq(&directory, path);
        let scope = if same_catalog {
            0
        } else if let Some(scope) = self.user_scope {
            scope
        } else {
            let mut host = self
                .dbhost
                .as_ref()
                .ok_or("User database host missing")?
                .borrow_mut();
            let scope = host.create()?;
            for volume in &volumes {
                host.open(scope, &volume.name, &[volume.open_for_update])
                    .map_err(|e| format!("UserBase.Open: {e:?}"))?;
            }
            self.user_scope = Some(scope);
            scope
        };
        let db = self.database_for(scope).map_err(|e| e.to_string())?;
        for name in aliases {
            self.scopes[0].borrow_mut().insert(name.clone(), db.clone());
            self.shared_globals.shadows.insert(name);
        }
        if !same_catalog {
            let mut descriptor = directory.borrow().clone();
            descriptor.insert("Base".into(), db);
            globals.insert("\0globals".into(), Value::Bool(false));
            if let Some(owner) = descriptor.get("\0catalog") {
                globals.insert(
                    "\0catalog".into(),
                    Value::String(format!("globals:{}", owner.text()).into()),
                );
            }
            descriptor.insert(
                "Globals".into(),
                Value::ReadOnlyObject(Rc::new(RefCell::new(globals))),
            );
            let view = Value::ReadOnlyObject(Rc::new(RefCell::new(descriptor)));
            if let Some(Value::Application(app)) = self.scopes[0].borrow().get("Application") {
                let mut app = app.borrow_mut();
                for (name, value) in exports {
                    let value = if matches!(&value, Value::Object(o) if Rc::ptr_eq(o, &directory)) {
                        view.clone()
                    } else {
                        value
                    };
                    let old = app.insert(name.clone(), value);
                    self.identity_bindings.push((name, old));
                }
            }
        }
        Ok((user, login))
    }

    pub(super) fn clear_identity(&mut self) {
        if self.identity_bindings.is_empty() {
            return;
        }
        if let Some(Value::Application(app)) = self.scopes[0].borrow().get("Application") {
            let mut app = app.borrow_mut();
            for (name, previous) in self.identity_bindings.drain(..) {
                if let Some(value) = previous {
                    app.insert(name, value);
                } else {
                    app.remove(&name);
                }
            }
        }
    }
}
