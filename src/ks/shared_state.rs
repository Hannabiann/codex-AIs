//! Startup bindings shared by the executors of a virtual directory.
//! Transferable values and supported host handles use the common object arena.
use super::*;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Globals {
    graph: Arc<shared_graph::Graph>,
}
#[derive(Default)]
pub(super) struct Binding {
    pub(super) globals: Option<Arc<Globals>>,
    local: Option<Rc<shared_graph::Local>>,
    pub(super) shadows: std::collections::HashSet<String>,
}
impl Binding {
    pub(super) fn get(&self, name: &str) -> Result<Option<Value>, Fault> {
        if self.shadows.contains(name) {
            return Ok(None);
        }
        match &self.local {
            Some(local) => local.global(name),
            None => Ok(None),
        }
    }
    pub(super) fn set(&mut self, name: &str, value: &Value) -> Result<(), Fault> {
        if self.shadows.contains(name) {
            return Ok(());
        }
        if let Some(local)=&self.local {
            if !local.set_global(name,value)? {self.shadows.insert(name.into());}
        }
        Ok(())
    }
    pub(super) fn delete(&mut self,name:&str)->Result<(),Fault> {
        if self.shadows.remove(name){return Ok(());}
        if let Some(local)=&self.local {local.delete_global(name)?;}
        Ok(())
    }
}
impl Runtime<'_> {
    pub(super) fn synchronize_shared_database(&self, id: u32) -> Result<(), Fault> {
        if let (Some(local), Some(db)) = (&self.shared_graph, &self.dbhost) {
            if let Some(scope) = local.known_scope(id) { db.borrow_mut().import_scope(&scope)?; }
        }
        Ok(())
    }
    pub(crate) fn shared_startup(&self) -> Arc<Globals> {
        self.shared_globals
            .globals
            .as_ref()
            .expect("initialized directory globals")
            .clone()
    }
    pub(crate) fn share_startup(
        &mut self,
        globals: Option<Arc<Globals>>,
    ) -> Result<Arc<Globals>, String> {
        let seed = globals.is_none();
        let globals = globals.unwrap_or_default();
        let Value::Object(directory) = self.scopes[0]
            .borrow()
            .get("this")
            .cloned()
            .ok_or("KS directory missing")?
        else {
            return Err("KS directory is not an object".into());
        };
        let local = shared_graph::Local::new(globals.graph.clone(), &self.scopes[0], &directory);
        if let Some(db) = &self.dbhost {
            for id in self.dbobjects.borrow().keys() {
                if let Some(scope) = db.borrow().export_scope(*id) {
                    local.remember_scope(&scope).map_err(|e| e.to_string())?;
                }
            }
        }
        if seed {
            let values = self.scopes[0].borrow().clone();
            local.seed_globals(&values).map_err(|e| e.to_string())?;
        }
        self.shared_globals.globals = Some(globals.clone());
        self.shared_globals.local = Some(local.clone());
        self.shared_graph = Some(local);
        Ok(globals)
    }
    pub(super) fn global_is_shared(&self, name: &str) -> bool {
        !self.request_parameters.iter().any(|p| p == name)
    }
    pub(super) fn declare(&mut self, name: String, value: Value) {
        if self.request_baseline.is_some() && self.scopes.len() == 1 {
            self.shared_globals.shadows.insert(name.clone());
        }
        self.scopes.last().unwrap().borrow_mut().insert(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(runtime: &mut Runtime<'_>) {
        let globals = runtime.scopes[0].borrow().clone();
        let Value::Object(directory) = &globals["this"] else {
            unreachable!()
        };
        runtime.request_baseline = Some((
            globals.clone(),
            directory.clone(),
            directory.borrow().clone(),
        ));
    }
    fn program(source: &str, compiled: bool) -> Vec<Stmt> {
        if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
        } else {
            parser::parse(source).unwrap()
        }
    }
    #[test]
    fn startup_counters_are_shared_without_losing_synchronized_increments() {
        for compiled in [false, true] {
            let mut owner = Runtime::new("/shared-test");
            owner
                .render(&program("counter=0;label='shared';alias=label;", compiled))
                .unwrap();
            let globals = owner.share_startup(None).unwrap();
            let threads: Vec<_> = (0..6)
                .map(|_| {
                    let globals = globals.clone();
                    std::thread::spawn(move || {
                        let mut runtime = Runtime::new("/shared-test");
                        runtime
                            .render(&program(
                                "counter=0;label='private bootstrap';alias=label;",
                                compiled,
                            ))
                            .unwrap();
                        runtime.share_startup(Some(globals)).unwrap();
                        let increment =
                            program("synchronized function next(){counter++;} next();", compiled);
                        for _ in 0..100 {
                            request(&mut runtime);
                            runtime.render(&increment).unwrap();
                            runtime.end_request();
                        }
                        assert_eq!(
                            runtime
                                .render(&program(
                                    "Output().PrintS(label,'/',label===label,'/',alias===label);",
                                    compiled
                                ))
                                .unwrap(),
                            "shared/True/True"
                        );
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
            assert_eq!(owner.get("counter").unwrap().text(), "600");
        }
    }
    #[test]
    fn arguments_declarations_and_new_request_variables_stay_local() {
        for compiled in [false, true] {
            let mut runtime = Runtime::new("/shared-shadow-test");
            runtime.render(&program("counter=10;", compiled)).unwrap();
            runtime.share_startup(None).unwrap();
            request(&mut runtime);
            runtime.request_parameters.push("counter".into());
            runtime.scopes[0]
                .borrow_mut()
                .insert("counter".into(), Value::integer(40));
            assert_eq!(
                runtime
                    .render(&program(
                        "counter++;newRequestValue=3;Output().PrintS(counter);",
                        compiled
                    ))
                    .unwrap(),
                "41"
            );
            runtime.end_request();
            assert_eq!(runtime.get("counter").unwrap().text(), "10");
            assert!(matches!(
                runtime.get("newRequestValue").unwrap(),
                Value::Null
            ));
            request(&mut runtime);
            assert_eq!(
                runtime
                    .render(&program(
                        "var counter=80;counter++;Output().PrintS(counter);",
                        compiled
                    ))
                    .unwrap(),
                "81"
            );
            runtime.end_request();
            assert_eq!(runtime.get("counter").unwrap().text(), "10");
            request(&mut runtime);
            assert!(runtime
                .render(&program("counter=22;throw 'failure';", compiled))
                .is_err());
            runtime.end_request();
            assert_eq!(runtime.get("counter").unwrap().text(), "22");
        }
    }
    #[test]
    fn startup_graphs_null_slots_and_type_changes_are_shared() {
        for compiled in [false, true] {
            let bootstrap="shared={n:1,a:[1]};shared.self=shared;alias=shared;empty=null;function bump(){shared.n++;} shared.bump=bump;";
            let mut owner = Runtime::new("/shared-graph-test");
            owner.render(&program(bootstrap, compiled)).unwrap();
            let globals = owner.share_startup(None).unwrap();
            let task = std::thread::spawn(move || {
                let mut r = Runtime::new("/shared-graph-test");
                r.render(&program(bootstrap, compiled)).unwrap();
                r.share_startup(Some(globals)).unwrap();
                request(&mut r);
                assert_eq!(r.render(&program("shared.bump();empty=shared;with(shared){n=5;}Output().PrintS(shared===alias,'/',shared.self===shared,'/',alias.n);",compiled)).unwrap(),"True/True/5");
                r.end_request();
                request(&mut r);
                r.render(&program("alias=42;", compiled)).unwrap();
                r.end_request();
            });
            task.join().unwrap();
            request(&mut owner);
            assert_eq!(
                owner
                    .render(&program(
                        "Output().PrintS(shared.n,'/',empty===shared,'/',alias);",
                        compiled
                    ))
                    .unwrap(),
                "5/True/42"
            );
            owner.end_request();
            request(&mut owner);
            assert_eq!(
                owner
                    .render(&program(
                        "function bump(){return 7;}Output().PrintS(bump());",
                        compiled
                    ))
                    .unwrap(),
                "7"
            );
            owner.end_request();
            request(&mut owner);
            assert_eq!(
                owner
                    .render(&program("bump();Output().PrintS(shared.n);", compiled))
                    .unwrap(),
                "6"
            );
            owner.end_request();
        }
    }
    #[test]
    fn startup_constructor_prototypes_survive_request_cleanup() {
        for compiled in [false, true] {
            let source="function Page(){this.title='';}Page.prototype.setTitle=function(t){this.title=t;};";
            let mut r = Runtime::new("/shared-prototype-test");
            r.render(&program(source, compiled)).unwrap();
            r.share_startup(None).unwrap();
            for _ in 0..3 {
                request(&mut r);
                assert_eq!(r.render(&program("var page=new Page();page.setTitle('report');Output().PrintS(page.title,'/',page instanceof Page);",compiled)).unwrap(),"report/True");
                r.end_request();
            }
        }
    }
    #[test]
    fn deleting_startup_binding_does_not_resurrect_it_in_later_requests() {
        for compiled in [false,true] {
            let mut owner=Runtime::new("/delete-global-test");
            owner.render(&program("counter=17;",compiled)).unwrap();
            let globals=owner.share_startup(None).unwrap();
            let mut other=Runtime::new("/delete-global-test");
            other.render(&program("counter=0;",compiled)).unwrap();
            other.share_startup(Some(globals)).unwrap();
            request(&mut owner);
            assert_eq!(owner.render(&program("var before=counter;var counter=80;var result=delete counter;Output().PrintS(result,'/',counter==before,'/',typeof counter);",compiled)).unwrap(),"/True/number");
            owner.end_request();request(&mut owner);
            assert_eq!(owner.render(&program("var before=counter;var result=delete counter;Output().PrintS(result,'/',typeof counter,'/',counter==before);",compiled)).unwrap(),"/undefined/False");
            owner.end_request();
            assert!(matches!(other.get("counter").unwrap(),Value::Null));
            request(&mut other);
            assert_eq!(other.render(&program("counter=42;Output().PrintS(counter);",compiled)).unwrap(),"42");
            other.end_request();
            assert!(matches!(other.get("counter").unwrap(),Value::Null));
            assert!(matches!(owner.get("counter").unwrap(),Value::Null));
        }
    }
    #[test]
    fn replica_request_signals_are_shared_but_bootstrap_handles_are_private() {
        let mut runtime = Runtime::new("/signal-test").with_replica_startup(true);
        runtime
            .render(
                &parser::parse(
                    "bootstrap=new Signal('ks-shared-state-test');bootstrap.SwitchOn();",
                )
                .unwrap(),
            )
            .unwrap();
        runtime.make_http_replica();
        assert_eq!(runtime.render(&parser::parse("var requestSignal=new Signal('ks-shared-state-test');Output().PrintS(requestSignal.Wait(0));").unwrap()).unwrap(), "True");
        let held = super::super::super::signal::Signal::named("ks-shared-state-test").unwrap();
        held.switch(true).unwrap();
        assert_eq!(
            runtime
                .render(&parser::parse("Output().PrintS(requestSignal.Wait(0));").unwrap())
                .unwrap(),
            "False"
        );
        runtime.scopes[0].borrow_mut().remove("requestSignal");
        drop(held);
        assert!(
            super::super::super::signal::Signal::named("ks-shared-state-test")
                .unwrap()
                .wait(0)
                .unwrap()
        );
    }
}
