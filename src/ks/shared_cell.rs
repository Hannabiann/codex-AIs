//! Thread-safe storage for host handles. No interpreter values or borrowed
//! database contexts may be put here: those still belong to their executor.
use std::sync::{Mutex, MutexGuard};
use std::cell::{OnceCell, Ref, RefCell, RefMut};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// Request-local handles keep the inexpensive RefCell path. Only publishing a
/// handle in the directory/global object graph promotes it to synchronized
/// storage; all previously obtained aliases then use the same shared state.
#[derive(Debug)]
pub struct LocalCell<T> {
    local: RefCell<Option<T>>,
    shared: OnceCell<Arc<Cell<T>>>,
}
pub enum Read<'a, T> { Local(Ref<'a, T>), Shared(MutexGuard<'a, T>) }
pub enum Write<'a, T> { Local(RefMut<'a, T>), Shared(MutexGuard<'a, T>) }
impl<T> Deref for Read<'_, T> {
    type Target=T;
    fn deref(&self)->&T { match self { Self::Local(v)=>v, Self::Shared(v)=>v } }
}
impl<T> Deref for Write<'_, T> {
    type Target=T;
    fn deref(&self)->&T { match self { Self::Local(v)=>v, Self::Shared(v)=>v } }
}
impl<T> DerefMut for Write<'_, T> {
    fn deref_mut(&mut self)->&mut T { match self { Self::Local(v)=>v, Self::Shared(v)=>v } }
}
impl<T> LocalCell<T> {
    pub fn new(value:T)->Self { Self { local:RefCell::new(Some(value)), shared:OnceCell::new() } }
    pub fn from_shared(value:Arc<Cell<T>>)->Self { Self { local:RefCell::new(None), shared:OnceCell::from(value) } }
    pub fn share(&self)->Arc<Cell<T>> {
        self.shared.get_or_init(||Arc::new(Cell::new(self.local.borrow_mut().take().expect("local host value")))).clone()
    }
    pub fn borrow(&self)->Read<'_,T> {
        match self.shared.get() {
            Some(v)=>Read::Shared(v.borrow()),
            None=>Read::Local(Ref::map(self.local.borrow(),|v|v.as_ref().expect("local host value"))),
        }
    }
    pub fn borrow_mut(&self)->Write<'_,T> {
        match self.shared.get() {
            Some(v)=>Write::Shared(v.borrow_mut()),
            None=>Write::Local(RefMut::map(self.local.borrow_mut(),|v|v.as_mut().expect("local host value"))),
        }
    }
    pub fn same(&self, other:&Self)->bool {
        std::ptr::eq(self,other) || matches!((self.shared.get(),other.shared.get()),(Some(a),Some(b)) if Arc::ptr_eq(a,b))
    }
}

#[derive(Debug)]
pub struct Cell<T>(Mutex<T>);
impl<T> Cell<T> {
    pub fn new(value: T) -> Self { Self(Mutex::new(value)) }
    pub fn borrow(&self) -> MutexGuard<'_, T> {
        self.0.lock().expect("KS host handle poisoned")
    }
    pub fn borrow_mut(&self) -> MutexGuard<'_, T> { self.borrow() }
    pub fn try_borrow(&self) -> Result<MutexGuard<'_, T>, ()> { self.0.try_lock().map_err(|_| ()) }
}

/// SQL metadata snapshots release the lock before querying the database or
/// reading another handle. Bulk result data is held in Arc, so reading a cursor
/// does not copy its row arrays.
#[derive(Debug)]
pub struct SnapshotCell<T>(Cell<T>);
impl<T: Clone> SnapshotCell<T> {
    pub fn new(value: T) -> Self { Self(Cell::new(value)) }
    pub fn borrow(&self) -> T { self.0.borrow().clone() }
    /// Copy only the requested metadata, then release the lock. The callback
    /// must not enter the database or lock another host handle.
    pub fn inspect<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        read(&self.0.borrow())
    }
    pub fn borrow_mut(&self) -> MutexGuard<'_, T> { self.0.borrow_mut() }
}
