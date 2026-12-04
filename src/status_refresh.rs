use crate::{aws, profile::Profile};
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

const MAX_ACTIVE_CHECKS: usize = 16;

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
        self.update_with(aws::check)
    }

    fn update_with<F>(&mut self, check_profile: F) -> Vec<FinishedCheck>
    where
        F: Fn(&Profile, &AtomicBool) -> Result<aws::Identity, aws::Error> + Clone + Send + 'static,
    {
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
            let check_profile = check_profile.clone();
            match thread::Builder::new()
                .name("awsctl-sts".into())
                .spawn(move || {
                    if worker_cancel.load(Ordering::Relaxed) {
                        return Err(aws::Error::Cancelled);
                    }
                    check_profile(&profile, &worker_cancel)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Auth;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Gate {
        started: std::sync::atomic::AtomicUsize,
        running: std::sync::atomic::AtomicUsize,
        peak: std::sync::atomic::AtomicUsize,
        cancelled: std::sync::atomic::AtomicUsize,
        released: AtomicBool,
    }

    impl Gate {
        fn check(&self, cancelled: &AtomicBool) -> Result<aws::Identity, aws::Error> {
            let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(running, Ordering::SeqCst);
            self.started.fetch_add(1, Ordering::SeqCst);
            while !self.released.load(Ordering::SeqCst) && !cancelled.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            self.running.fetch_sub(1, Ordering::SeqCst);
            if cancelled.load(Ordering::Relaxed) {
                self.cancelled.fetch_add(1, Ordering::SeqCst);
                Err(aws::Error::Cancelled)
            } else {
                Ok(identity())
            }
        }
    }

    fn identity() -> aws::Identity {
        aws::Identity {
            account: "111122223333".into(),
            arn: "arn:aws:iam::111122223333:user/fixture".into(),
        }
    }

    fn profile(name: impl Into<String>) -> Profile {
        Profile {
            name: name.into(),
            region: None,
            account_id: None,
            auth: Auth::Existing,
            has_config: true,
            has_credentials: false,
            has_inline_credentials: false,
            dependents: Vec::new(),
        }
    }

    fn wait_until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "worker condition timed out");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn starts_sixteen_checks_and_refills_without_exceeding_the_limit() {
        let gate = Arc::new(Gate::default());
        let checker = {
            let gate = Arc::clone(&gate);
            move |_: &Profile, cancelled: &AtomicBool| gate.check(cancelled)
        };
        let mut refresh = StatusRefresh::default();
        for index in 0..20 {
            refresh.enqueue(&profile(index.to_string()));
        }
        assert!(refresh.update_with(checker.clone()).is_empty());
        wait_until(|| gate.started.load(Ordering::SeqCst) == 16);
        assert_eq!(gate.peak.load(Ordering::SeqCst), 16);
        assert_eq!(refresh.pending_names().count(), 20);
        assert!(refresh.update_with(checker.clone()).is_empty());
        assert_eq!(gate.started.load(Ordering::SeqCst), 16);

        gate.released.store(true, Ordering::SeqCst);
        wait_until(|| {
            refresh
                .active
                .iter()
                .all(|check| check.worker.is_finished())
        });
        assert_eq!(refresh.update_with(checker.clone()).len(), 16);
        wait_until(|| {
            refresh
                .active
                .iter()
                .all(|check| check.worker.is_finished())
        });
        assert_eq!(refresh.update_with(checker).len(), 4);
        assert_eq!(gate.started.load(Ordering::SeqCst), 20);
        assert_eq!(gate.peak.load(Ordering::SeqCst), 16);
        assert_eq!(refresh.pending_names().count(), 0);
    }

    #[test]
    fn returns_fast_results_and_starts_queued_work_while_the_first_check_is_slow() {
        let gate = Arc::new(Gate::default());
        let checker = {
            let gate = Arc::clone(&gate);
            move |profile: &Profile, cancelled: &AtomicBool| {
                if profile.name == "slow" {
                    gate.check(cancelled)
                } else {
                    Ok(identity())
                }
            }
        };
        let mut refresh = StatusRefresh::default();
        refresh.enqueue(&profile("slow"));
        for index in 0..17 {
            refresh.enqueue(&profile(index.to_string()));
        }
        refresh.update_with(checker.clone());
        wait_until(|| {
            refresh
                .active
                .iter()
                .filter(|check| check.worker.is_finished())
                .count()
                == 15
        });
        let mut finished = refresh.update_with(checker.clone());
        wait_until(|| {
            finished.extend(refresh.update_with(checker.clone()));
            finished.len() == 17
        });
        assert!(
            finished
                .iter()
                .all(|check| check.name != "slow" && check.result.is_ok())
        );
        assert_eq!(refresh.pending_names().collect::<Vec<_>>(), vec!["slow"]);
        gate.released.store(true, Ordering::SeqCst);
        wait_until(|| refresh.active[0].worker.is_finished());
        let finished = refresh.update_with(checker);
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].name, "slow");
    }

    #[test]
    fn deduplicates_and_prioritizes_pending_profiles() {
        let gate = Arc::new(Gate::default());
        let checker = {
            let gate = Arc::clone(&gate);
            move |_: &Profile, cancelled: &AtomicBool| gate.check(cancelled)
        };
        let mut refresh = StatusRefresh::default();
        for index in 0..20 {
            refresh.enqueue(&profile(index.to_string()));
        }
        refresh.prioritize(&profile("19"));
        refresh.prioritize(&profile("19"));
        assert_eq!(refresh.pending_names().next(), Some("19"));
        refresh.update_with(checker);
        refresh.enqueue(&profile("19"));
        refresh.enqueue(&profile("18"));
        refresh.prioritize(&profile("19"));
        assert_eq!(refresh.pending_names().count(), 20);
    }

    #[test]
    fn cancels_every_worker_and_discards_the_old_generation() {
        let gate = Arc::new(Gate::default());
        let checker = {
            let gate = Arc::clone(&gate);
            move |_: &Profile, cancelled: &AtomicBool| gate.check(cancelled)
        };
        let mut refresh = StatusRefresh::default();
        for index in 0..20 {
            refresh.enqueue(&profile(index.to_string()));
        }
        refresh.update_with(checker);
        wait_until(|| gate.started.load(Ordering::SeqCst) == 16);
        refresh.clear();
        assert_eq!(gate.cancelled.load(Ordering::SeqCst), 16);
        assert_eq!(refresh.pending_names().count(), 0);
        refresh.enqueue(&profile("fresh"));
        refresh.update_with(|_, _| Ok(identity()));
        wait_until(|| refresh.active[0].worker.is_finished());
        let finished = refresh.update_with(|_, _| Ok(identity()));
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].name, "fresh");
    }
}
