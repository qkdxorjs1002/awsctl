use crate::{aws, profile::Profile};
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

const MAX_ACTIVE_CHECKS: usize = 4;

pub struct FinishedCheck {
    pub name: String,
    pub result: Result<aws::Identity, aws::Error>,
}

struct ActiveCheck {
    name: String,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<Result<aws::Identity, aws::Error>>,
}

#[derive(Default)]
pub struct StatusRefresh {
    queued: VecDeque<Profile>,
    active: Vec<ActiveCheck>,
}

impl StatusRefresh {
    pub fn enqueue(&mut self, profile: &Profile) {
        if !self.pending_names().any(|name| name == profile.name) {
            self.queued.push_back(profile.clone());
        }
    }

    pub fn prioritize(&mut self, profile: &Profile) {
        if self.active.iter().any(|check| check.name == profile.name) {
            return;
        }
        let queued = self
            .queued
            .iter()
            .position(|entry| entry.name == profile.name)
            .and_then(|index| self.queued.remove(index));
        self.queued
            .push_front(queued.unwrap_or_else(|| profile.clone()));
    }

    pub fn update(&mut self) -> Vec<FinishedCheck> {
        let mut finished = Vec::new();
        let mut index = 0;
        while index < self.active.len() {
            if self.active[index].worker.is_finished() {
                let check = self.active.remove(index);
                finished.push(FinishedCheck {
                    name: check.name,
                    result: check.worker.join().unwrap_or(Err(aws::Error::Failed)),
                });
            } else {
                index += 1;
            }
        }

        for _ in self.active.len()..MAX_ACTIVE_CHECKS {
            let Some(profile) = self.queued.pop_front() else {
                break;
            };
            let name = profile.name.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            match thread::Builder::new()
                .name("awsctl-sts".into())
                .spawn(move || {
                    if worker_cancel.load(Ordering::Relaxed) {
                        return Err(aws::Error::Cancelled);
                    }
                    aws::check(&profile, &worker_cancel)
                }) {
                Ok(worker) => self.active.push(ActiveCheck {
                    name,
                    cancel,
                    worker,
                }),
                Err(_) => finished.push(FinishedCheck {
                    name,
                    result: Err(aws::Error::Failed),
                }),
            }
        }
        finished
    }

    pub fn pending_names(&self) -> impl Iterator<Item = &str> {
        self.active
            .iter()
            .map(|check| check.name.as_str())
            .chain(self.queued.iter().map(|profile| profile.name.as_str()))
    }

    pub fn clear(&mut self) {
        for check in &self.active {
            check.cancel.store(true, Ordering::Relaxed);
        }
        self.queued.clear();
        for check in self.active.drain(..) {
            let _ = check.worker.join();
        }
    }
}

impl Drop for StatusRefresh {
    fn drop(&mut self) {
        self.clear();
    }
}
