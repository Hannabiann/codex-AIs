//! Named manual-reset signals shared across KS contexts in this process.
//! Native Wait (006e51b0) uses seconds and returns true on timeout.
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, OnceLock, Weak},
    time::Duration,
};
#[derive(Debug, Default)]
pub struct Signal {
    on: Mutex<bool>,
    changed: Condvar,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn infinite_wait_is_manual_reset_and_cancellable() {
        let signal = Arc::new(Signal::default());
        let (sent, ready) = std::sync::mpsc::channel();
        let waiter = signal.clone();
        let thread = std::thread::spawn(move || { sent.send(()).unwrap(); waiter.wait_infinite() });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        signal.switch(true).unwrap();
        thread.join().unwrap().unwrap();
        assert!(!signal.wait(0).unwrap());
        signal.switch(false).unwrap();
        assert!(signal.wait(0).unwrap());

        let control = Arc::new(crate::execution::Control::default());
        let task = control.clone();
        let (sent, ready) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let _scope = crate::execution::Scope::enter(task);
            sent.send(()).unwrap();
            signal.wait_infinite()
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        control.cancel();
        assert!(thread.join().unwrap().is_err());
    }
}
static SIGNALS: OnceLock<Mutex<HashMap<String, Weak<Signal>>>> = OnceLock::new();
impl Signal {
    pub fn named(name: &str) -> Result<Arc<Self>, String> {
        if name.is_empty() || name.len() > 1024 || name.contains('\0') {
            return Err("invalid Signal name".into());
        }
        let mut pool = SIGNALS
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| "signal pool poisoned")?;
        pool.retain(|_, v| v.strong_count() > 0);
        if let Some(s) = pool.get(name).and_then(Weak::upgrade) {
            return Ok(s);
        }
        if pool.len() >= 2048 {
            return Err("named Signal limit".into());
        }
        let signal = Arc::new(Self::default());
        pool.insert(name.into(), Arc::downgrade(&signal));
        Ok(signal)
    }
    pub fn switch(&self, on: bool) -> Result<(), String> {
        *self.on.lock().map_err(|_| "signal poisoned")? = on;
        if on {
            self.changed.notify_all();
        }
        Ok(())
    }
    pub fn wait(&self, seconds: u32) -> Result<bool, String> {
        self.wait_until(Some(Duration::from_secs(seconds as u64)))
    }
    pub fn wait_infinite(&self) -> Result<(), String> {
        self.wait_until(None).map(|_| ())
    }
    fn wait_until(&self, limit: Option<Duration>) -> Result<bool, String> {
        let start = std::time::Instant::now();
        let mut state = self.on.lock().map_err(|_| "signal poisoned")?;
        while !*state {
            crate::execution::check()?;
            let pause = match limit {
                Some(limit) => match limit.checked_sub(start.elapsed()) {
                    Some(left) => left.min(Duration::from_millis(50)),
                    None => return Ok(true),
                },
                None => Duration::from_millis(50),
            };
            state = self
                .changed
                .wait_timeout(state, pause)
                .map_err(|_| "signal poisoned")?
                .0;
        }
        Ok(false)
    }
}
