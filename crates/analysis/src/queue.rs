//! Background analysis queue supporting pause, cancel, retry, progress,
//! priority promotion, and restart resumption (LIB-03, Section 8).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::melody::AnalysisInputMode;

/// Lifecycle state of an analysis queue item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnalysisJobState {
    Pending,
    Running { progress: f32 },
    Completed,
    Failed { error: String },
    Cancelled,
}

/// A queued analysis task for one track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisJob {
    pub track_id: String,
    pub track_title: String,
    pub mode: AnalysisInputMode,
    pub priority: u32,
    pub state: AnalysisJobState,
}

/// Priority-ordered resumable analysis queue (LIB-03).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisQueue {
    jobs: VecDeque<AnalysisJob>,
    paused: bool,
    max_concurrency_idle: usize,
    max_concurrency_practicing: usize,
    practicing: bool,
}

impl AnalysisQueue {
    #[must_use]
    pub fn new(max_concurrency_idle: usize) -> Self {
        Self {
            jobs: VecDeque::new(),
            paused: false,
            max_concurrency_idle: max_concurrency_idle.max(1),
            max_concurrency_practicing: 1,
            practicing: false,
        }
    }

    /// Limits background concurrency during active practice (Section 8).
    pub fn set_practicing(&mut self, practicing: bool) {
        self.practicing = practicing;
    }

    #[must_use]
    pub fn effective_max_concurrency(&self) -> usize {
        if self.practicing {
            self.max_concurrency_practicing
        } else {
            self.max_concurrency_idle
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    #[must_use]
    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    /// Adds a track to the queue if not already pending or running.
    pub fn enqueue(
        &mut self,
        track_id: impl Into<String>,
        track_title: impl Into<String>,
        mode: AnalysisInputMode,
        priority: u32,
    ) {
        let tid = track_id.into();
        if let Some(existing) = self.jobs.iter_mut().find(|j| j.track_id == tid) {
            match existing.state {
                AnalysisJobState::Pending => {
                    existing.priority = existing.priority.max(priority);
                    existing.mode = mode;
                    return;
                }
                AnalysisJobState::Running { .. } => return,
                AnalysisJobState::Failed { .. }
                | AnalysisJobState::Cancelled
                | AnalysisJobState::Completed => {
                    existing.state = AnalysisJobState::Pending;
                    existing.priority = priority;
                    existing.mode = mode;
                    return;
                }
            }
        }
        self.jobs.push_back(AnalysisJob {
            track_id: tid,
            track_title: track_title.into(),
            mode,
            priority,
            state: AnalysisJobState::Pending,
        });
    }

    /// Moves a selected track ahead of the background queue (Core Journey 1 / LIB-03).
    pub fn prioritize(&mut self, track_id: &str) -> bool {
        let max_prio = self.jobs.iter().map(|j| j.priority).max().unwrap_or(0);
        if let Some(pos) = self.jobs.iter().position(|j| j.track_id == track_id)
            && let Some(mut job) = self.jobs.remove(pos)
        {
            job.priority = max_prio + 10;
            if matches!(
                job.state,
                AnalysisJobState::Failed { .. } | AnalysisJobState::Cancelled
            ) {
                job.state = AnalysisJobState::Pending;
            }
            self.jobs.push_front(job);
            return true;
        }
        false
    }

    /// Pops the next highest-priority pending job if concurrency and pause state allow.
    pub fn claim_next_pending(&mut self) -> Option<AnalysisJob> {
        if self.paused {
            return None;
        }
        let running_count = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state, AnalysisJobState::Running { .. }))
            .count();
        if running_count >= self.effective_max_concurrency() {
            return None;
        }

        let best_idx = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, j)| j.state == AnalysisJobState::Pending)
            .max_by_key(|(_, j)| j.priority)
            .map(|(idx, _)| idx)?;

        let job = &mut self.jobs[best_idx];
        job.state = AnalysisJobState::Running { progress: 0.0 };
        Some(job.clone())
    }

    /// Updates progress of a running job.
    pub fn update_progress(&mut self, track_id: &str, progress: f32) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.track_id == track_id)
            && matches!(job.state, AnalysisJobState::Running { .. })
        {
            job.state = AnalysisJobState::Running {
                progress: progress.clamp(0.0, 1.0),
            };
        }
    }

    pub fn mark_completed(&mut self, track_id: &str) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.track_id == track_id) {
            job.state = AnalysisJobState::Completed;
        }
    }

    pub fn mark_failed(&mut self, track_id: &str, error: impl Into<String>) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.track_id == track_id) {
            job.state = AnalysisJobState::Failed {
                error: error.into(),
            };
        }
    }

    pub fn cancel(&mut self, track_id: &str) -> bool {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.track_id == track_id) {
            job.state = AnalysisJobState::Cancelled;
            return true;
        }
        false
    }

    /// Forgets a deleted track's job, which could only fail if it was tried again.
    pub fn remove(&mut self, track_id: &str) {
        self.jobs.retain(|j| j.track_id != track_id);
    }

    /// Forgets every job. The queue stays paused if it was.
    pub fn clear(&mut self) {
        self.jobs.clear();
    }

    pub fn retry(&mut self, track_id: &str) -> bool {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.track_id == track_id) {
            job.state = AnalysisJobState::Pending;
            return true;
        }
        false
    }

    /// Resets any `Running` jobs back to `Pending` on application restart so
    /// incomplete results never appear as final and pending work resumes (LIB-03).
    pub fn recover_after_restart(&mut self) {
        for job in &mut self.jobs {
            if matches!(job.state, AnalysisJobState::Running { .. }) {
                job.state = AnalysisJobState::Pending;
            }
        }
    }

    #[must_use]
    pub fn jobs(&self) -> &VecDeque<AnalysisJob> {
        &self.jobs
    }

    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.state,
                    AnalysisJobState::Pending | AnalysisJobState::Running { .. }
                )
            })
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_prioritize_pause_retry_and_restart_recovery() {
        let mut q = AnalysisQueue::new(2);
        q.enqueue("t1", "Song 1", AnalysisInputMode::FullMix, 1);
        q.enqueue("t2", "Song 2", AnalysisInputMode::FullMix, 1);
        assert!(q.prioritize("t2"));

        let first = q.claim_next_pending().unwrap();
        assert_eq!(first.track_id, "t2");

        // Pause prevents claiming additional jobs.
        q.set_paused(true);
        assert!(q.claim_next_pending().is_none());
        q.set_paused(false);

        // Simulate crash/restart while t2 was running -> recovers to Pending.
        q.recover_after_restart();
        let resumed = q.claim_next_pending().unwrap();
        assert_eq!(resumed.track_id, "t2");

        q.mark_failed("t2", "corrupt frame");
        assert!(q.retry("t2"));
        assert_eq!(q.claim_next_pending().unwrap().track_id, "t2");
    }

    /// Unlike a cancelled job, a removed one is no longer listed and cannot be retried.
    #[test]
    fn removed_jobs_are_gone_and_the_others_stay() {
        let mut q = AnalysisQueue::new(1);
        for id in ["t1", "t2", "t3"] {
            q.enqueue(id, "Song", AnalysisInputMode::FullMix, 1);
        }
        q.prioritize("t1");
        assert_eq!(q.claim_next_pending().unwrap().track_id, "t1");
        q.remove("t1");
        assert!(!q.retry("t1"));
        // The running one no longer holds up the next.
        assert!(q.claim_next_pending().is_some());
        assert_eq!(q.jobs().len(), 2);

        q.set_paused(true);
        q.clear();
        assert!(q.jobs().is_empty());
        assert!(q.is_paused());
    }
}
