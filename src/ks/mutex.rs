//! Named locks shared by KS contexts in this process. ScriptMutex re-entry
//! through the same handle is idempotent (native FUN_00772ef0).
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Condvar, Mutex, OnceLock, Weak},
    thread::ThreadId,
    time::{Duration, Instant},
};
#[derive(Debug, Default)]
struct State {
    owner: Option<ThreadId>,
    holds: HashSet<u64>,
}
#[derive(Debug, Default)]
struct Lock {
    state: Mutex<State>,
    changed: Condvar,
}
type Pool = Mutex<HashMap<String, Weak<Lock>>>;
static POOL: OnceLock<Pool> = OnceLock::new();
#[derive(Debug)]
pub struct NamedMutex {
    lock: Arc<Lock>,
    id: u64,
}
impl NamedMutex {
    fn identity() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    pub fn unnamed() -> Self {
        Self {
            lock: Arc::new(Lock::default()),
            id: Self::identity(),
        }
    }
    pub fn new(name: &str) -> Result<Self, String> {
        if name.is_empty() || name.len() > 1024 || name.contains('\0') {
            return Err("invalid Mutex name".into());
        }
        let mut pool = POOL
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| "mutex registry poisoned")?;
        pool.retain(|_, v| v.strong_count() > 0);
        let lock = if let Some(v) = pool.get(name).and_then(Weak::upgrade) {
            v
        } else {
            if pool.len() >= 1024 {
                return Err("named mutex limit".into());
            }
            let v = Arc::new(Lock::default());
            pool.insert(name.into(), Arc::downgrade(&v));
            v
        };
        Ok(Self { lock, id: Self::identity() })
    }
    pub fn acquire(&self, timeout: Option<Duration>) -> Result<bool, String> {
        let owner = std::thread::current().id();
        let start = Instant::now();
        let mut s = self.lock.state.lock().map_err(|_| "mutex poisoned")?;
        while s.owner.is_some_and(|o| o != owner) {
            crate::execution::check()?;
            s = if let Some(limit) = timeout {
                let Some(left) = limit.checked_sub(start.elapsed()) else {
                    return Ok(false);
                };
                let (next, result) = self
                    .lock
                    .changed
                    .wait_timeout(s, left.min(Duration::from_millis(50)))
                    .map_err(|_| "mutex poisoned")?;
                if result.timed_out() && start.elapsed() >= limit {
                    return Ok(false);
                }
                next
            } else {
                self.lock
                    .changed
                    .wait_timeout(s, Duration::from_millis(50))
                    .map_err(|_| "mutex poisoned")?
                    .0
            };
        }
        s.owner = Some(owner);
        s.holds.insert(self.id);
        Ok(true)
    }
    pub fn release(&self) -> Result<(), String> {
        let mut s = self.lock.state.lock().map_err(|_| "mutex poisoned")?;
        if !s.holds.contains(&self.id) { return Ok(()); }
        if s.owner != Some(std::thread::current().id()) {
            return Err("mutex belongs to another thread".into());
        }
        s.holds.remove(&self.id);
        if s.holds.is_empty() {
            s.owner = None;
            self.lock.changed.notify_one();
        }
        Ok(())
    }
}
impl Drop for NamedMutex {
    fn drop(&mut self) {
        // No script can access this handle after its last Arc is dropped.
        // The last reference may be released by a different executor.
        if let Ok(mut s) = self.lock.state.lock() {
            if s.holds.remove(&self.id) && s.holds.is_empty() {
                s.owner = None;
                self.lock.changed.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_handle_does_not_treat_another_threads_hold_as_reentry() {
        let m=Arc::new(NamedMutex::unnamed());
        m.acquire(None).unwrap();m.acquire(None).unwrap();
        let other=m.clone();
        std::thread::spawn(move || {
            assert!(!other.acquire(Some(Duration::ZERO)).unwrap());
            assert!(other.release().is_err());
        }).join().unwrap();
        m.release().unwrap();
        std::thread::spawn(move || {
            assert!(m.acquire(Some(Duration::ZERO)).unwrap());m.release().unwrap();
        }).join().unwrap();
    }
}
