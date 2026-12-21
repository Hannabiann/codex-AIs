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
/// Timers posted from a live HTTP call are independent of its executor.
/// KS can wait for a signal before the submitting request returns. A
/// bounded, ordered set also avoids one sleeping thread per delayed call.
#[derive(Debug, Default, Clone)]
pub(crate) struct HttpTimers(Arc<Pending>);

#[derive(Debug, Default)]
struct Pending {
    // Sequence numbers preserve insertion order on a coarse clock.
    queue: Mutex<BTreeMap<(std::time::Instant, u64), String>>,
    changed: std::sync::Condvar,
}

impl HttpTimers {
    fn submit(&self, path: &str, delay: u32) -> bool {
        if path.len() > 4096 || path.chars().any(char::is_control) || crate::shutdown::requested() {
            return false;
        }
        let Some(deadline) =
            std::time::Instant::now().checked_add(std::time::Duration::from_secs(u64::from(delay)))
        else {
            return false;
        };
        let Ok(mut jobs) = self.0.queue.lock() else {
            return false;
        };
        if jobs.len() >= 1024 || crate::shutdown::requested() {
            return false;
        }
        let order = jobs
            .range((deadline, 0)..=(deadline, u64::MAX))
            .next_back()
            .map_or(0, |((_, n), _)| n + 1);
        jobs.insert((deadline, order), path.to_owned());
        self.0.changed.notify_one();
        true
    }

    pub(crate) fn next(&self) -> Option<String> {
        use std::time::{Duration, Instant};
        let mut jobs = self.0.queue.lock().ok()?;
        loop {
            // Allow requests already waiting for a Signal to drain. Long
            // delays cannot hold a server shutdown open after HTTP drained.
            let mut timeout = Duration::from_millis(40);
            if let Some((&(deadline, _), _)) = jobs.first_key_value() {
                let Some(left) = deadline
                    .checked_duration_since(Instant::now())
                    .filter(|d| !d.is_zero())
                else {
                    return jobs.pop_first().map(|(_, v)| v);
                };
                timeout = timeout.min(left);
            }
            if crate::shutdown::idle_worker_can_exit(1) {
                return None;
            }
            jobs = self.0.changed.wait_timeout(jobs, timeout).ok()?.0;
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<String> {
        let Ok(jobs) = self.0.queue.lock() else {
            return Vec::new();
        };
        let now = std::time::Instant::now();
        jobs.iter()
            .map(|(&(deadline, _), path)| {
                let ms = deadline.saturating_duration_since(now).as_millis();
                format!(
                    "{} — через {} с",
                    crate::monitor::safe_url(path),
                    ms.div_ceil(1000)
                )
            })
            .collect()
    }
}

#[derive(Debug, Default)]
pub struct Scheduler {
    state: Arc<Mutex<Schedule>>,
    staged: Option<Vec<Change>>,
    http_timers: Option<HttpTimers>,
}
// Settings need an isolated proposal, not a second handle to the live timers.
impl Clone for Scheduler {
    fn clone(&self) -> Self {
        Self {
            state: Arc::new(Mutex::new(self.state.lock().unwrap().clone())),
            staged: Some(Vec::new()),
            http_timers: None,
        }
    }
}
#[derive(Debug, Clone)]
pub enum When {
    Delay(u32),
    Daily(u16),
    Delete,
}
/// The KS timer accepts hours and minutes delimited by a colon. Each
/// component uses a decimal prefix (no digits means zero). This is the
/// script ABI, not a validator for the administrator's time input.
pub fn parse_time(s:&str)->Option<When>{
    if s=="deletetask" {return Some(When::Delete);}
    fn prefix(part:&str)->Option<u16>{
        let mut bytes=part.trim_start_matches(|c:char|c.is_ascii_whitespace()).bytes().peekable();
        let negative=matches!(bytes.peek(),Some(b'-'));
        if matches!(bytes.peek(),Some(b'+'|b'-')){bytes.next();}
        let mut number=0u16;
        for digit in bytes.take_while(u8::is_ascii_digit){
            number=number.checked_mul(10)?.checked_add(u16::from(digit-b'0'))?;
        }
        (!negative||number==0).then_some(number)
    }
    let mut fields=s.splitn(3,':');
    let h=prefix(fields.next()?)?;
    let m=prefix(fields.next()?)?;
    if h>=24 || m>=60 || prefix(fields.next().unwrap_or(""))?!=0{return None;}
    Some(When::Daily(h*60+m))
}
impl Scheduler {
    pub(crate) fn shared(&self) -> Self {
        Self {
            state: self.state.clone(),
            staged: None,
            http_timers: self.http_timers.clone(),
        }
    }
    pub(crate) fn publish_after<T>(&self, proposal: Self, commit: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let changes = proposal.staged.unwrap_or_default();
        if changes.is_empty() { return commit(); }
        // Replay only the settings' edits. Replacing the whole table would lose
        // timers added by an active background job while SaveState was running.
        let mut current = self.state.lock().unwrap();
        let mut next = current.clone();
        for change in changes {
            next.schedule(
                change.path,
                change.when,
                change.now,
                change.day,
                change.minute,
            )?;
        }
        // Validate against the live schedule before publishing any registry changes.
        let value = commit()?;
        *current = next;
        Ok(value)
    }
    pub fn daily_time(&self, path: &str) -> Option<u16> {
        self.state
            .lock()
            .unwrap()
            .daily
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(path))
            .map(|(_, d)| d.minute)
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
    pub(crate) fn attach(&mut self, sender: Option<HttpTimers>) {
        self.http_timers = sender;
    }

    pub(crate) fn post(&self, path: &str, delay: u32) -> Option<bool> {
        self.http_timers
            .as_ref()
            .map(|timers| timers.submit(path, delay))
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
        // A replacement or deletetask addresses the daily slot by path
        // independently of the case of the form name. One-shots are separate.
        if !matches!(when, When::Delay(_)) {
            self.daily.retain(|key, _| !key.eq_ignore_ascii_case(&path));
            if matches!(when, When::Delete) {
                return Ok(());
            }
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
