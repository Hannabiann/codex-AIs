//! A KS object has two ways to refer to its storage. Integer subscripts
//! address slots. Names acquire a slot in order of creation. Iteration and
//! serialization see only the names, in byte order, not the slot numbers.
use super::*;

type Fields = HashMap<String, Value>;
const ORDER: &str = "\0ks.order";
const SLOT: &str = "\0ks.slot:";
const INVALID: &str = "\0ks.invalid";

// Only names occupy directory space. A sparse write to obj[500000] costs
// one entry. Anonymous values are stored in the ordinary graph so aliases,
// object lifetimes, snapshots and shared-directory updates work as usual.
#[derive(Default, Debug, Clone)]
pub(super) struct Order {
    next: u32,
    names: Vec<(u32, Box<str>)>,
}

impl Order {
    fn name(&self, index: u32) -> Option<&str> {
        let i = self.names.binary_search_by_key(&index, |p| p.0).ok()?;
        Some(&self.names[i].1)
    }
}

pub(super) fn empty() -> Fields {
    static EMPTY: std::sync::OnceLock<Arc<Order>> = std::sync::OnceLock::new();
    let order = EMPTY.get_or_init(Arc::default).clone();
    HashMap::from([(ORDER.to_owned(), Value::ObjectOrder(order))])
}

pub(super) fn tracked(fields: &Fields) -> bool {
    fields.contains_key(ORDER)
}

fn builtin(name: &str) -> bool {
    matches!(name, "constructor" | "prototype" | "valueOf")
}

fn slot(key: &str) -> Option<u32> {
    key.strip_prefix(SLOT)?.parse().ok()
}

// A numeric assignment can bind to a field created while the right hand
// side was evaluated. Resolve the slot again when committing the store.
pub(super) fn insert(fields: &mut Fields, mut key: String, value: Value) {
    if let Some(Value::ObjectOrder(order)) = fields.get(ORDER) {
        if key == INVALID || key == ORDER || builtin(&key) {
            return;
        }
        let index = slot(&key);
        if let Some(name) = index.and_then(|i| order.name(i)) {
            key = name.to_owned();
        }
        if !fields.contains_key(&key) {
            let Some(Value::ObjectOrder(order)) = fields.get_mut(ORDER) else {
                unreachable!()
            };
            let order = Arc::make_mut(order);
            if let Some(index) = index {
                order.next = order.next.max(index + 1);
            } else {
                order.names.push((order.next, key.as_str().into()));
                order.next += 1;
            }
        }
    }
    fields.insert(key, value);
}

pub(super) fn remove(fields: &mut Fields, key: &str) {
    if let Some(Value::ObjectOrder(order)) = fields.get_mut(ORDER) {
        // Deleting a name leaves a hole. A later definition appends.
        // delete of an unnamed numeric slot does not erase its value.
        if key.starts_with('\0') || builtin(key) {
            return;
        }
        if let Some(i) = order
            .names
            .iter()
            .position(|(_, name)| name.as_ref() == key)
        {
            Arc::make_mut(order).names.remove(i);
        }
    }
    fields.remove(key);
}

fn index_key(fields: &Fields, index: i64) -> String {
    let Ok(index) = u32::try_from(index) else {
        return INVALID.into();
    };
    if index >= 0x7fff0000 {
        return INVALID.into();
    }
    if let Some(Value::ObjectOrder(order)) = fields.get(ORDER) {
        if let Some(name) = order.name(index) {
            return name.to_owned();
        }
    }
    format!("{SLOT}{index}")
}

pub(super) fn sort_names(keys: &mut [String]) {
    if keys.iter().all(|k| k.is_ascii()) {
        keys.sort_unstable();
    } else {
        keys.sort_by_cached_key(|k| encoding_rs::WINDOWS_1251.encode(k).0.into_owned());
    }
}

impl Runtime<'_> {
    // Instruction 0x31 interns a computed name while evaluating the
    // reference, even for a read. Direct member lookup (0x2f) does not.
    // Host objects and arrays retain their own indexing conventions.
    pub(super) fn indexed_key(&self, base: &Value, key: Value) -> Result<String, Fault> {
        // 0x31 requires an object before interpreting the subscript, even
        // when that subscript evaluates to a valid identifier. A literal
        // name encoded by 0x2f instead raises 7010 on property access.
        if matches!(base, Value::Null) { return Err(Fault::api(7002,"")); }
        if matches!(&key, Value::String(_)) {
            if let Value::Host(h @ super::super::host::Handle::Rows(_)) = base {
                let name = Self::property_key(base, key);
                if !sql_properties::row_builtin(&name) && name != "FreeTextStatistic" {
                    if let Some(fields) = self.sql_properties.properties(h) {
                        sql_properties::reserve(&fields,&name)?;
                    }
                }
                return Ok(name);
            }
            if let Value::ReadStream(s) = base {
                if s.borrow().sql.is_some() {
                    let name = Self::property_key(base, key);
                    if !sql_stream::builtin(&name) && name != "toString" {
                        sql_properties::reserve(&s.properties,&name)?;
                    }
                    return Ok(name);
                }
            }
            if let Value::Object(object) | Value::ReadOnlyObject(object) = base {
                let (catalog, request) = {
                    let fields = object.borrow();
                    (fields.get("\0catalog").map(Value::text),
                     matches!(fields.get("\0typename"), Some(Value::String(t)) if t.borrow().as_str() == "Request"))
                };
                if catalog.is_some() || request {
                    let name = Self::property_key(base, key);
                    if !name.contains('\0') && !builtin(&name) && name != "toString"
                        && !object.borrow().contains_key(&name)
                        && !(web_request::directory_type(object).is_some()
                            && matches!(name.as_str(), "Base" | "Globals" | "At" | "SaveState"))
                        && !(object.borrow().contains_key("\0globals")
                            && self.global_property(object, &name)?.is_some())
                        && self.classes.member(base, &name)?.is_none()
                    {
                        if let Some(owner) = catalog {
                            self.catalog_names.reserve(owner, &name)?;
                        } else {
                            let mut fields = object.borrow_mut();
                            if fields.len() >= 10_000 { return Err("KS object member limit".into()); }
                            fields.insert(name.clone(), Value::Null);
                        }
                    }
                    return Ok(name);
                }
            }
        }
        let Value::Object(object) = base else {
            return Ok(Self::property_key(base, key));
        };
        shared_graph::refresh(object)?;
        {
            let fields = object.borrow();
            if !tracked(&fields) {
                // The current HTTP connection also interns a computed name.
                // A later unqualified assignment can resolve that entry. A
                // literal property (0x2f) does not reserve it. This slot
                // belongs only to the current connection.
                let connection = matches!(fields.get("\0typename"),
                    Some(Value::String(t)) if t.borrow().as_str() == "Connection")
                    && matches!(self.scopes[0].borrow().get("this"),
                        Some(Value::Object(root)) if Rc::ptr_eq(root, object));
                drop(fields);
                let reserve = connection && matches!(&key, Value::String(_));
                let name = Self::property_key(base, key);
                if reserve
                    && !name.contains('\0')
                    && !builtin(&name)
                    && name != "toString"
                    && Self::property(object, &name)?.is_none()
                {
                    let mut fields = object.borrow_mut();
                    if fields.len() >= 10000 {
                        return Err("KS object member limit".into());
                    }
                    fields.insert(name.clone(), Value::Null);
                }
                return Ok(name);
            }
            match &key {
                Value::Number(Number::Integer(i)) => return Ok(index_key(&fields, *i)),
                Value::Scalar(n) if matches!(**n, boxed_scalar::Scalar::Number(_)) => {
                    if let Number::Integer(i) = n.integer()? {
                        return Ok(index_key(&fields, i));
                    }
                }
                _ => {}
            }
        }
        let mut name = key.text();
        if let Some(end) = name.find('\0') {
            name.truncate(end);
        }
        if builtin(&name)
            || name == "toString"
            || object.borrow().contains_key(&name)
            || self.classes.member(base, &name)?.is_some()
            || Self::property(object, &name)?.is_some()
        {
            return Ok(name);
        }
        let mutation = shared_graph::Mutation::begin(Some(object), Some(&name))?;
        {
            let mut fields = object.borrow_mut();
            if !fields.contains_key(&name) {
                if fields.len() > 10000 {
                    return Err("KS object member limit".into());
                }
                insert(&mut fields, name.clone(), Value::Null);
            }
        }
        mutation.finish(Ok(()))?;
        Ok(name)
    }

    pub(super) fn expression_key(&mut self, base: &Value, expr: &Expr) -> Result<String, Fault> {
        if let Some(name) = expr.member_name() {
            return Ok(Self::property_key(base, Value::String(name.to_owned().into())));
        }
        let key = self.eval(expr)?;
        self.indexed_key(base, key)
    }
}
