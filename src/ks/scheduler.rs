use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
#[derive(Debug, Clone)]
struct Daily {
    minute: u16,
    last_day: i64,
}
#[derive(Debug, Default, Clone)]
struct Schedule {
    daily: BTreeMap<String, Daily>,
    once: Vec<(u64, String)>,
}
#[derive(Debug, Clone)]
struct Change {
    path: String,
    when: When,
    now: u64,
    day: i64,
    minute: u16,
}
/// One timer table per virtual directory. Only the owner drains due timers;
/// scheduled work on another executor may add or reschedule them.
#[derive(Debug, Default)]
pub struct Scheduler {
    state: Arc<Mutex<Schedule>>,
    staged: Option<Vec<Change>>,
}
// Settings need an isolated proposal, not a second handle to the live timers.
impl Clone for Scheduler {
    fn clone(&self) -> Self {
        Self {
            state: Arc::new(Mutex::new(self.state.lock().unwrap().clone())),
            staged: Some(Vec::new()),
        }
    }
}
#[derive(Debug, Clone)]
pub enum When {
    Delay(u32),
    Daily(u16),
    Delete,
}
pub fn parse_time(s: &str) -> Option<When> {
    if s == "deletetask" {
        return Some(When::Delete);
    }
    let v: Vec<_> = s.split(':').collect();
    if !(v.len() == 2 || v.len() == 3)
        || v.iter()
            .any(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let h = v[0].parse::<u16>().ok()?;
    let m = v[1].parse::<u16>().ok()?;
    if h >= 24 || m >= 60 || v.len() == 3 && v[2].parse::<u32>().ok()? != 0 {
        return None;
    }
    Some(When::Daily(h * 60 + m))
}
impl Scheduler {
    pub(crate) fn shared(&self) -> Self {
        Self {
            state: self.state.clone(),
            staged: None,
        }
    }
    pub(crate) fn publish(&self, proposal: Self) -> Result<(), String> {
        // Replay only the settings' edits. Replacing the whole table would lose
        // timers added by an active background job while SaveState was running.
        let mut current = self.state.lock().unwrap();
        let mut next = current.clone();
        for change in proposal.staged.unwrap_or_default() {
            next.schedule(
                change.path,
                change.when,
                change.now,
                change.day,
                change.minute,
            )?;
        }
        *current = next;
        Ok(())
    }
    pub fn daily_time(&self, path: &str) -> Option<u16> {
        self.state.lock().unwrap().daily.get(path).map(|d| d.minute)
    }
    pub fn snapshot(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .daily
            .iter()
            .map(|(p, d)| {
                format!(
                    "{} — ежедневно {:02}:{:02}, местное время",
                    crate::monitor::safe_url(p),
                    d.minute / 60,
                    d.minute % 60
                )
            })
            .chain(
                state
                    .once
                    .iter()
                    .map(|(t, p)| format!("{} — Unix UTC {t}", crate::monitor::safe_url(p))),
            )
            .collect()
    }
    pub fn schedule(
        &mut self,
        path: String,
        when: When,
        now: u64,
        day: i64,
        minute: u16,
    ) -> Result<(), String> {
        self.state
            .lock()
            .unwrap()
            .schedule(path.clone(), when.clone(), now, day, minute)?;
        if let Some(staged) = &mut self.staged {
            staged.push(Change {
                path,
                when,
                now,
                day,
                minute,
            });
        }
        Ok(())
    }
    pub fn due(&mut self, now: u64, day: i64, minute: u16) -> Vec<String> {
        self.state.lock().unwrap().due(now, day, minute)
    }
    /// An explicit synchronous join may execute its own freshly posted job.
    /// Consume its wakeup too, so ~mp_at cannot execute a different future job.
    pub(crate) fn take_once(&self, path: &str, now: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(index) = state.once.iter().position(|(time, p)| *time <= now && p == path) else { return false; };
        state.once.remove(index);
        true
    }
}
impl Schedule {
    fn schedule(
        &mut self,
        path: String,
        when: When,
        now: u64,
        day: i64,
        minute: u16,
    ) -> Result<(), String> {
        if path.len() > 4096 || path.chars().any(char::is_control) {
            return Err("invalid At path".into());
        }
        if matches!(when, When::Delete) {
            self.daily.remove(&path);
            return Ok(());
        }
        if self.daily.len() + self.once.len() >= 1024 {
            return Err("At task limit".into());
        }
        match when {
            When::Delay(s) => self.once.push((
                now.checked_add(s as u64).ok_or("At deadline overflow")?,
                path,
            )),
            When::Daily(m) => {
                self.daily.insert(
                    path,
                    Daily {
                        minute: m,
                        last_day: if minute >= m { day } else { day - 1 },
                    },
                );
            }
            When::Delete => unreachable!(),
        }
        Ok(())
    }
    pub fn due(&mut self, now: u64, day: i64, minute: u16) -> Vec<String> {
        let mut out = Vec::new();
        self.once.retain(|(t, p)| {
            if *t <= now {
                out.push(p.clone());
                false
            } else {
                true
            }
        });
        for (p, t) in &mut self.daily {
            if day > t.last_day && minute >= t.minute {
                t.last_day = day;
                out.push(p.clone());
            }
        }
        out
    }
}
pub fn clock() -> Result<(u64, i64, u16), String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    #[cfg(unix)]
    let (y, m, d, h, min) = unsafe {
        let t = libc::time_t::try_from(now).map_err(|_| "clock overflow")?;
        let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
        if libc::localtime_r(&t, tm.as_mut_ptr()).is_null() {
            return Err("localtime failed".into());
        }
        let t = tm.assume_init();
        (
            t.tm_year + 1900,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
        )
    };
    #[cfg(windows)]
    let (y, m, d, h, min) = unsafe {
        #[repr(C)]
        struct SystemTime {
            year: u16,
            month: u16,
            weekday: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(t: *mut SystemTime);
        }
        let mut t = std::mem::MaybeUninit::<SystemTime>::uninit();
        GetLocalTime(t.as_mut_ptr());
        let t = t.assume_init();
        (
            t.year as i32,
            t.month as i32,
            t.day as i32,
            t.hour as i32,
            t.minute as i32,
        )
    };
    Ok((
        now,
        y as i64 * 372 + m as i64 * 31 + d as i64,
        (h * 60 + min) as u16,
    ))
}
