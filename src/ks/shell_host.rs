//! KS Shell metadata. Command dispatch is separate from host introspection.
use super::*;

pub(super) const LIST: &str = "KeyboardLayoutListObj";
pub(super) const LAYOUT: &str = "KeyboardLayoutObj";

pub(super) fn kind(o: &Object) -> Option<&'static str> {
    let map = o.borrow();
    match map.get("\0typename") {
        Some(Value::String(name)) => match name.borrow().as_str() {
            LIST => Some(LIST),
            LAYOUT => Some(LAYOUT),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn login() -> Value {
    #[cfg(windows)]
    let name = "USERNAME";
    #[cfg(not(windows))]
    let name = "USER";
    Value::String(std::env::var(name).unwrap_or_default().into())
}

#[cfg(windows)]
mod os {
    // HKL is a handle scoped to the current interactive session. KS
    // exposes its low word as a language ID, not the native pointer.
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetKeyboardLayoutList(n: i32, layouts: *mut isize) -> i32;
        fn ActivateKeyboardLayout(layout: isize, flags: u32) -> isize;
    }

    fn handles() -> Vec<isize> {
        // SAFETY: a zero-length call does not dereference the pointer.
        let n = unsafe { GetKeyboardLayoutList(0, std::ptr::null_mut()) };
        if n <= 0 {
            return Vec::new();
        }
        let mut layouts = vec![0; n as usize];
        // SAFETY: layouts is writable and has space for n HKLs. The list
        // can change in between the two calls.
        let used = unsafe { GetKeyboardLayoutList(n, layouts.as_mut_ptr()) };
        layouts.truncate(used.max(0) as usize);
        layouts
    }
    pub(super) fn ids() -> Vec<u16> {
        handles().into_iter().map(|h| h as u16).collect()
    }
    pub(super) fn activate(id: u16) {
        if let Some(h) = handles().into_iter().find(|&h| h as u16 == id) {
            // SAFETY: only pass an installed HKL, never a script-supplied
            // handle. No process-wide or persistence flags.
            unsafe {
                ActivateKeyboardLayout(h, 0);
            }
        }
    }
}

/// Non-Windows hosts have no HKL namespace.
#[cfg(not(windows))]
mod os {
    pub(super) fn ids() -> Vec<u16> {
        Vec::new()
    }
    pub(super) fn activate(_: u16) {}
}

pub(super) fn layouts() -> Value {
    let mut entries = HashMap::from([("\0typename".into(), Value::String(LIST.into()))]);
    let mut ids = Vec::new();
    for id in os::ids() {
        ids.push(id.to_string());
        let item = HashMap::from([
            ("\0typename".into(), Value::String(LAYOUT.into())),
            ("languageId".into(), Value::integer(i64::from(id))),
        ]);
        entries
            .entry(id.to_string())
            .or_insert_with(|| Value::ReadOnlyObject(Rc::new(RefCell::new(item))));
    }
    entries.insert("\0languages".into(), Value::String(ids.join(",").into()));
    Value::ReadOnlyObject(Rc::new(RefCell::new(entries)))
}

pub(super) fn keys(o: &Object) -> Enumeration {
    let mut ids = Vec::new();
    if let Some(Value::String(s)) = o.borrow().get("\0languages") {
        for part in s.borrow().split(',') {
            if let Ok(n) = part.parse::<u16>() {
                ids.push(Value::integer(i64::from(n)));
            }
        }
    }
    Enumeration::Keys(ids.into_iter())
}

pub(super) fn activate(receiver: Option<&Value>) -> Result<Value, Fault> {
    let Some(Value::ReadOnlyObject(o)) = receiver else {
        return Err(Fault::api(7010, ""));
    };
    if kind(o) != Some(LAYOUT) {
        return Err(Fault::api(7010, ""));
    }
    if let Some(Value::Number(n)) = o.borrow().get("languageId") {
        os::activate(n.as_f64() as u16);
    }
    Ok(Value::Null)
}
