//! Only stateless court-exchange entry points may leave the At owner. General
//! At closures and ~mp_at still depend on that owner's KS globals/job queue.
use super::{RequestContext, RequestJob};
use std::{collections::{HashMap, VecDeque}, sync::{Arc, Mutex}};
use crate::monitor::{Monitor, State};
use tokio::sync::{mpsc, Semaphore};

pub(super) fn accepts(path: &str) -> bool {
    ["/20a/~sendDocsAuto", "/20a/~sendDocsAutoGet"]
        .iter().any(|p| path.eq_ignore_ascii_case(p))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase { Pending, Running, Cancelled, Finished }

pub(super) struct Execution(Arc<Mutex<Phase>>);
impl Execution {
    pub(super) fn start(&self) -> bool {
        let mut phase = self.0.lock().unwrap();
        if *phase != Phase::Pending { return false; }
        *phase = Phase::Running;
        true
    }
}
impl Drop for Execution {
    fn drop(&mut self) { *self.0.lock().unwrap() = Phase::Finished; }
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
}
impl Pending {
    pub(super) fn enqueue(&mut self, path: String, minute: Option<u16>, monitor: &Arc<Monitor>) {
        assert!(accepts(&path));
        let key = path.to_ascii_lowercase();
        if self.entries.get(&key).is_some_and(|e| *e.phase.lock().unwrap() != Phase::Finished) {
            return; // At most one outstanding send and one receive, including queue wait.
        }
        let id = monitor.start(&path, "At", true);
        monitor.group(id, "Тяжёлые");
        let phase = Arc::new(Mutex::new(Phase::Pending));
        self.entries.insert(key, Entry { id, path: path.clone(), minute, phase: phase.clone() });
        self.waiting.push_back(RequestJob {
            id,
            request: RequestContext { target: path, method: "At".into(), ..Default::default() },
            authorization: None,
            // An At job has no HTTP consumer. Only the private background marker
            // allows a worker to execute despite a closed response channel.
            reply: tokio::sync::oneshot::channel().0,
            control: Arc::new(Default::default()),
            queued: None,
            background: Some(Execution(phase)),
        });
    }

    pub(super) fn flush(&mut self, sender: &mpsc::Sender<RequestJob>, queue: &Arc<Semaphore>,
        monitor: &Arc<Monitor>, time: impl Fn(&str) -> Option<u16>) {
        self.entries.retain(|_, entry| {
            let mut phase = entry.phase.lock().unwrap();
            if *phase == Phase::Pending && entry.minute.is_some() && time(&entry.path) != entry.minute {
                *phase = Phase::Cancelled;
                monitor.finish(entry.id, "расписание изменено до исполнения", State::Cancelled);
            }
            *phase != Phase::Finished
        });
        while let Some(mut job) = self.waiting.pop_front() {
            if *job.background.as_ref().unwrap().0.lock().unwrap() == Phase::Cancelled { continue; }
            let Ok(permit) = queue.clone().try_acquire_owned() else {
                self.waiting.push_front(job);
                break;
            };
            job.queued = Some(permit);
            match sender.try_send(job) {
                Ok(()) => (),
                Err(mpsc::error::TrySendError::Full(mut job)) => {
                    job.queued.take();
                    self.waiting.push_front(job);
                    break;
                },
                Err(mpsc::error::TrySendError::Closed(job)) => {
                    monitor.finish(job.id, "очередь тяжёлых исполнителей закрыта", State::Error);
                    crate::runtime_logs::error("At", "Court exchange worker queue closed");
                },
            }
        }
    }
}
