//! Mutable KS strings. Clones keep identity; transformations create new values.
//! Local strings use RefCell. Publishing into a shared KS graph promotes the
//! same cell, so aliases obtained before publication remain live.
use super::shared_cell::{Cell, LocalCell, Read};
use std::{fmt, rc::Rc, sync::Arc};

#[derive(Clone, Debug)]
pub(super) struct Text(pub Rc<LocalCell<String>>);
impl Text {
    pub fn borrow(&self) -> Read<'_, String> {
        self.0.borrow()
    }
    pub fn replace(&self, value: String) {
        *self.0.borrow_mut() = value;
    }
    // Return an owned name before dispatching a host method. Keeping a read
    // guard in a match scrutinee would also hold it while formatting errors
    // or reading an argument that aliases this string.
    pub fn to_ascii_lowercase(&self) -> String {
        self.borrow().to_ascii_lowercase()
    }
    pub fn same(&self, other: &Self) -> bool {
        self.0.same(&other.0)
    }
    pub fn share(&self) -> Arc<Cell<String>> {
        self.0.share()
    }
    pub fn from_shared(value: Arc<Cell<String>>) -> Self {
        Self(Rc::new(LocalCell::from_shared(value)))
    }
}
impl From<String> for Text {
    fn from(value: String) -> Self {
        Self(Rc::new(LocalCell::new(value)))
    }
}
impl From<&str> for Text {
    fn from(value: &str) -> Self {
        value.to_owned().into()
    }
}
impl From<Rc<str>> for Text {
    fn from(value: Rc<str>) -> Self {
        value.to_string().into()
    }
}
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.borrow().fmt(f)
    }
}
impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        if self.same(other) {
            return true;
        }
        // Local comparisons need no copies. Never acquire two shared string
        // locks together: another executor may compare the reverse pair.
        match self.borrow() {
            Read::Local(a) => *a == *other.borrow(),
            Read::Shared(a) => {
                let snapshot = a.clone();
                drop(a);
                snapshot == *other.borrow()
            }
        }
    }
}
impl Eq for Text {}
