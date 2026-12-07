//! Heavy scheduled work. The native ~mp_at processor uses shared KS globals,
//! signals and timers, with one invocation at a time per catalog queue.
use super::{RequestContext, RequestJob};
use crate::monitor::{Monitor, State};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, Semaphore};

pub(super) fn accepts(path: &str) -> bool {
    ["/20a/~sendDocsAuto", "/20a/~sendDocsAutoGet", "/20a/~mp_at"]
        .iter()
        .any(|p| path.eq_ignore_ascii_case(p))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Pending,
    Running,
    Cancelled,
    Finished,
}

pub(super) struct Execution(Arc<Mutex<Phase>>);
impl Execution {
    pub(super) fn start(&self) -> bool {
        let mut phase = self.0.lock().unwrap();
        if *phase != Phase::Pending {
            return false;
        }
        *phase = Phase::Running;
        true
    }
}
impl Drop for Execution {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = Phase::Finished;
    }
}
struct Entry {
    id: u64,
    path: String,
    minute: Option<u16>,
    phase: Arc<Mutex<Phase>>,
}

#[derive(Default)]
pub(super) struct Pending {
    entries: HashMap<String, Entry>,
    waiting: VecDeque<RequestJob>,
    wakeups: VecDeque<(String, Option<u16>)>,
    admission: super::admission::Ticket,
}
impl Pending {
    pub(super) fn enqueue(&mut self, path: String, minute: Option<u16>, monitor: &Arc<Monitor>) {
        assert!(accepts(&path));
        let key = path.to_ascii_lowercase();
        if self
            .entries
            .get(&key)
            .is_some_and(|e| *e.phase.lock().unwrap() != Phase::Finished)
        {
            // Each ~mp_at invocation consumes one native job. Keep wakeups that
            // arrive while it runs or waits for a heavy executor; do not merge
            // them like duplicate daily send/receive invocations.
            if key == "/20a/~mp_at" {
                self.wakeups.push_back((path, minute));
            }
            return;
        }
        let id = monitor.start(&path, "At", true);
        monitor.group(id, "Тяжёлые");
        let phase = Arc::new(Mutex::new(Phase::Pending));
        self.entries.insert(
            key,
            Entry {
                id,
                path: path.clone(),
                minute,
                phase: phase.clone(),
            },
        );
        self.waiting.push_back(RequestJob {
            id,
            request: RequestContext {
                target: path,
                method: "At".into(),
                ..Default::default()
            },
            authorization: None,
            // An At job has no HTTP consumer. Only the private background marker
            // allows a worker to execute despite a closed response channel.
            reply: tokio::sync::oneshot::channel().0,
            control: Arc::new(Default::default()),
            queued: None,
            background: Some(Execution(phase)),
        });
    }

    pub(super) fn flush(
        &mut self,
        sender: &mpsc::Sender<RequestJob>,
        queue: &Arc<Semaphore>,
        monitor: &Arc<Monitor>,
        time: impl Fn(&str) -> Option<u16>,
    ) {
        self.entries.retain(|_, entry| {
            let mut phase = entry.phase.lock().unwrap();
            if *phase == Phase::Pending
                && entry.minute.is_some()
                && time(&entry.path) != entry.minute
            {
                *phase = Phase::Cancelled;
                monitor.finish(
                    entry.id,
                    "расписание изменено до исполнения",
                    State::Cancelled,
                );
            }
            *phase != Phase::Finished
        });
        for (path, minute) in std::mem::take(&mut self.wakeups) {
            if minute.is_none() || time(&path) == minute {
                self.enqueue(path, minute, monitor);
            }
        }
        while let Some(mut job) = self.waiting.pop_front() {
            if *job.background.as_ref().unwrap().0.lock().unwrap() == Phase::Cancelled {
                self.admission.cancel();
                continue;
            }
            let permit = match self.admission.poll(queue) {
                std::task::Poll::Ready(Ok(permit)) => permit,
                std::task::Poll::Pending => {
                    self.waiting.push_front(job);
                    break;
                }
                std::task::Poll::Ready(Err(_)) => {
                    monitor.finish(job.id, "диспетчер KS остановлен", State::Error);
                    continue;
                }
            };
            job.queued = Some(permit);
            match sender.try_send(job) {
                Ok(()) => (),
                Err(mpsc::error::TrySendError::Full(mut job)) => {
                    job.queued.take();
                    self.waiting.push_front(job);
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(job)) => {
                    monitor.finish(job.id, "очередь тяжёлых исполнителей закрыта", State::Error);
                    crate::runtime_logs::error("At", "Court exchange worker queue closed");
                }
            }
        }
    }
}
