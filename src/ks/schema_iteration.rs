//! Index the immutable DefArea collection for guarded for-in loops.
//! The program still executes the original KS body, including every operation
//! after the first comparison. No source text, form name or schema ID is used.
use super::{schema_view::View, Expr, Runtime, Stmt, Value};
use crate::db::schema::Schema;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct Cache(HashMap<(usize, u16), Rc<Index>>);

impl Cache {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    fn index(&mut self, view: &View) -> Option<Rc<Index>> {
        let (schema, area) = view.field_source()?;
        let key = (Arc::as_ptr(schema) as usize, area);
        if let Some(index) = self.0.get(&key) {
            return Some(index.clone());
        }
        let index = Rc::new(Index::build(schema, area));
        if self.0.len() >= 1024 {
            self.clear();
        }
        self.0.insert(key, index.clone());
        Some(index)
    }
}

struct Index {
    // A Weak pins the allocation identity without keeping detached catalogs
    // alive. Distinct KS wrappers over the same snapshot can share this index.
    schema: Weak<Schema>,
    area: u16,
    keys: Vec<u16>,
    by_type: HashMap<u16, Vec<usize>>,
}

impl Index {
    fn matches(&self, view: &View) -> bool {
        view.field_source().is_some_and(|(schema, id)| {
            id == self.area && self.schema.as_ptr() == Arc::as_ptr(schema)
        })
    }

    fn build(schema: &Arc<Schema>, area: u16) -> Self {
        let fields = &schema.areas[&area].fields;
        let mut keys = Vec::with_capacity(fields.len());
        let mut by_type = HashMap::<_, Vec<_>>::new();
        for (&key, field) in fields {
            by_type.entry(field.kind).or_default().push(keys.len());
            keys.push(key);
        }
        Self {
            schema: Arc::downgrade(schema),
            area,
            keys,
            by_type,
        }
    }
}

#[derive(Clone)]
pub(super) struct Cursor {
    index: Rc<Index>,
    source: Option<String>,
    filter: Option<(String, u16)>,
    next: usize,
    hit: usize,
}

impl Cache {
    pub(super) fn cursor(&mut self, area: &View) -> Option<Cursor> {
        Some(Cursor {
            index: self.index(area)?,
            source: None,
            filter: None,
            next: 0,
            hit: 0,
        })
    }
}

impl Cursor {
    pub(super) fn plan(
        &mut self,
        runtime: &Runtime<'_>,
        binding: &Stmt,
        source: &Expr,
        body: &Stmt,
    ) {
        let Expr::Name(name) = source else { return };
        self.source = Some(name.clone());
        if runtime.with_objects.is_empty()
            && runtime.instruction_limit.is_none()
            && (runtime.scopes.len() > 1 || runtime.request_baseline.is_none())
            && crate::ks_policy::enabled(crate::ks_policy::Shortcut::SchemaIteration)
        {
            self.filter = guarded_kind(binding, name, body);
        }
    }

    pub(super) fn next(
        &mut self,
        runtime: &mut Runtime<'_>,
        source: Option<&Value>,
    ) -> Option<Value> {
        // KS keeps the ordinal position, not the last key. The bytecode VM
        // supplies the current collection on each step. For parsed source
        // observe local rebinding without re-evaluating arbitrary expressions.
        let scope = runtime.scopes.last()?;
        let local = scope.borrow();
        let current = source.or_else(|| self.source.as_ref().and_then(|n| local.get(n)));
        if let Some(Value::Definition(area)) = current {
            if !self.index.matches(area) {
                if let Some(index) = runtime.schema_fields.index(area) {
                    self.index = index;
                    self.hit = 0;
                }
            }
        }
        if self.next >= self.index.keys.len() {
            return None;
        }
        if let Some((key, kind)) = &self.filter {
            // Deleting the local loop variable can turn its next assignment
            // into a write to an outer scope. Never elide such a write.
            if local.contains_key(key)
                && !super::shared_graph::is_shared(scope)
                && matches!(current, Some(Value::Definition(view)) if self.index.matches(view))
            {
                let hits = self.index.by_type.get(kind).map_or(&[][..], Vec::as_slice);
                while hits.get(self.hit).is_some_and(|&i| i < self.next) {
                    self.hit += 1;
                }
                // A rejected final row still assigns the loop key and field.
                self.next = hits
                    .get(self.hit)
                    .copied()
                    .unwrap_or(self.index.keys.len() - 1);
            }
        }
        let key = self.index.keys[self.next];
        self.next += 1;
        Some(Value::integer(i64::from(key)))
    }
}

// Only skip a prefix of pure operations: read the current field, then
// test its numeric type. Disjunction, else, extra instructions, and any
// effects before the comparison require ordinary evaluation.
fn guarded_kind(binding: &Stmt, collection: &str, body: &Stmt) -> Option<(String, u16)> {
    let Stmt::Var(bind) = binding.unlocated() else {
        return None;
    };
    let [(key, None)] = bind.as_slice() else {
        return None;
    };
    let Stmt::Block(statements) = body.unlocated() else {
        return None;
    };
    let [load, guard] = statements.as_slice() else {
        return None;
    };
    let Stmt::Var(vars) = load.unlocated() else {
        return None;
    };
    let [(field, Some(Expr::Member(base, subscript)))] = vars.as_slice() else {
        return None;
    };
    if field == key
        || field == collection
        || key == collection
        || !matches!(base.as_ref(), Expr::Name(n) if n == collection)
        || !matches!(subscript.as_ref(), Expr::Name(n) if n == key)
    {
        return None;
    }
    let Stmt::If(test, _, None) = guard.unlocated() else {
        return None;
    };
    let mut condition = test;
    while let Expr::Binary(op, lhs, _) = condition {
        if op != "&&" {
            break;
        }
        condition = lhs;
    }
    let Expr::Binary(op, lhs, rhs) = condition else {
        return None;
    };
    if op != "==" {
        return None;
    }
    let (member, value) = match (&**lhs, &**rhs) {
        (m @ Expr::Member(..), Expr::Number(n)) | (Expr::Number(n), m @ Expr::Member(..)) => (m, n),
        _ => return None,
    };
    let Expr::Member(object, property) = member else {
        return None;
    };
    let kind = value.as_f64() as u16;
    (matches!(&**object, Expr::Name(n) if n == field)
        && matches!(&**property, Expr::String(s) if s == "Type")
        && f64::from(kind) == value.as_f64())
    .then(|| (key.clone(), kind))
}
