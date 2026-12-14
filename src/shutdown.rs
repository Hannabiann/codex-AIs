//! Stop admission before draining HTTP and KS. Console callbacks must not
//! take a lock, allocate, write logs, or call into the async runtime.
use std::io;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

const RUNNING: u8 = 0;
const STOP_REQUESTED: u8 = 1;
const HTTP_DRAINED: u8 = 2;
const REPLICAS_DONE: u8 = 3;
static STATE: AtomicU8 = AtomicU8::new(RUNNING);

pub fn request() {
    // Repeated signals must not move the shutdown sequence backwards.
    let _ = STATE.compare_exchange(RUNNING, STOP_REQUESTED, Ordering::AcqRel, Ordering::Acquire);
}

pub fn requested() -> bool {
    STATE.load(Ordering::Acquire) != RUNNING
}

pub async fn signal() {
    while !requested() {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

pub fn http_drained() {
    STATE.store(HTTP_DRAINED, Ordering::Release);
}

pub fn replicas_done() {
    STATE.store(REPLICAS_DONE, Ordering::Release);
}

// A replica may still be waiting for initialization by the owner after
// losing its HTTP client. Keep servicing warm-up calls until all have exited.
pub fn idle_worker_can_exit(index: usize) -> bool {
    let threshold = if index == 0 { REPLICAS_DONE } else { HTTP_DRAINED };
    STATE.load(Ordering::Acquire) >= threshold
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(callback: extern "system" fn(u32) -> i32, add: i32) -> i32;
    fn Sleep(milliseconds: u32);
}

#[cfg(windows)]
extern "system" fn console(event: u32) -> i32 {
    match event {
        0 | 1 => request(), // Ctrl+C / Ctrl+Break
        2 | 5 | 6 => {
            // This Windows-owned thread is separate from main. Returning
            // TRUE here would ask Windows to terminate us, even between
            // the end of run_server and the Tokio runtime's destruction.
            // Let main own process exit (including the exit code). The OS
            // still enforces the console-close deadline independently.
            request();
            unsafe { Sleep(u32::MAX) }; // INFINITE, ends with the process
        }
        _ => return 0,
    }
    1
}

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    request();
}

pub fn install() -> io::Result<()> {
    #[cfg(windows)]
    if unsafe { SetConsoleCtrlHandler(console, 1) } == 0 {
        let err = io::Error::last_os_error();
        // A process launched without a console has no console close events.
        if err.raw_os_error() != Some(6) {
            return Err(err);
        }
    }
    #[cfg(unix)]
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_signal as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        if libc::sigemptyset(&mut action.sa_mask) != 0
            || libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0
            || libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
