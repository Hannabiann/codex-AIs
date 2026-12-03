//! Retained invocation arguments, materialized only when KS or diagnostics
//! reads function.arguments. Pending values preserve the call-time scalars.
use super::{Object, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Debug)]
enum State {
    Pending(Vec<Value>),
    Materialized(Object),
}

#[derive(Debug)]
pub(super) struct CallArguments(RefCell<State>);

impl CallArguments {
    pub(super) fn new(values: Vec<Value>) -> Rc<Self> {
        Rc::new(Self(RefCell::new(State::Pending(values))))
    }

    pub(super) fn object(&self) -> Object {
        let mut state = self.0.borrow_mut();
        if let State::Materialized(object) = &*state {
            return object.clone();
        }
        let State::Pending(values) = std::mem::replace(&mut *state, State::Pending(Vec::new())) else {
            unreachable!();
        };
        let mut map = HashMap::with_capacity(values.len() + 1);
        map.insert("length".into(), Value::numeric(values.len() as f64));
        for (i, value) in values.into_iter().enumerate() {
            map.insert(i.to_string(), value);
        }
        let object = Rc::new(RefCell::new(map));
        *state = State::Materialized(object.clone());
        object
    }

    // Request cleanup must see pending handles without forcing materialization.
    // Once materialized, visit only the map: removed/replaced arguments must
    // not keep their original database handles alive through a second copy.
    pub(super) fn roots(&self) -> Vec<Value> {
        match &*self.0.borrow() {
            State::Pending(values) => values.clone(),
            State::Materialized(object) => vec![Value::Arguments(object.clone())],
        }
    }
}
