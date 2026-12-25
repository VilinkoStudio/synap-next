//! Host policy only. The store decides what survives, the worker decides when to yield.
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use synap_store::{GcCycle, GcReport, StoreError, Volume, GC_PRESSURE, MAIN_HISTORY};

pub(crate) const IDLE: Duration = Duration::from_secs(30);
const MAX_DELAY: Duration = Duration::from_secs(120);

pub(crate) struct Scheduler {
    completed: usize,
    sampled: usize,
    due: Instant,
    retry_after: Instant,
    cycle: Option<GcCycle>,
    last: Option<GcReport>,
    error: Option<String>,
}

impl Scheduler {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            completed: 0,
            sampled: 0,
            due: now + MAX_DELAY,
            retry_after: now,
            cycle: None,
            last: None,
            error: None,
        }
    }

    /// An opening pass covers work left by interrupted sessions or offline writes.
    /// While running, poll the job queue after every slice rather than waiting for idle.
    ///
    /// `None` means there is nothing to come back for: only a job on this thread can
    /// add work, so the caller sleeps until the next one instead of waking to look.
    pub(crate) fn tick(&mut self, volume: &Volume, now: Instant, idle: bool) -> Option<Duration> {
        let work = volume.gc_work();
        let pending = work.wrapping_sub(self.completed);
        if self.cycle.is_none() {
            if now < self.retry_after {
                return Some(self.retry_after - now);
            }
            if self.last.is_some_and(|report| !report.interrupted)
                && self.error.is_none()
                && pending == 0
            {
                return None;
            }
            if !idle && pending < GC_PRESSURE && now < self.due {
                return Some(IDLE.min(self.due - now));
            }
            self.sampled = work;
        }
        let result = match self.cycle.take() {
            Some(cycle) => cycle.step(volume),
            None => volume.start_gc(MAIN_HISTORY).map(ControlFlow::Continue),
        };
        Some(self.record(result, now))
    }

    fn record(
        &mut self,
        result: Result<ControlFlow<GcReport, GcCycle>, StoreError>,
        now: Instant,
    ) -> Duration {
        match result {
            Ok(ControlFlow::Continue(next)) => {
                self.cycle = Some(next);
                Duration::ZERO
            }
            Ok(ControlFlow::Break(report)) => {
                self.last = Some(report);
                if report.interrupted {
                    // A foreground commit reused a candidate or changed the retained roots.
                    self.retry_after = now + Duration::from_secs(1);
                    self.due = self.retry_after;
                    return Duration::from_secs(1);
                }
                self.error = None;
                self.completed = self.sampled;
                self.due = now + MAX_DELAY;
                if report.nodes_removed + report.blocks_removed + report.history_removed > 0 {
                    eprintln!("synap-engine gc: {report:?}");
                }
                // Work committed during collection belongs to the next round.
                Duration::ZERO
            }
            Err(error) => {
                eprintln!("synap-engine gc failed: {error}");
                self.error = Some(error.to_string());
                self.retry_after = now + IDLE;
                self.due = self.retry_after;
                IDLE
            }
        }
    }

    pub(crate) fn diagnostics(&self, volume: &Volume) -> Value {
        json!({
            "running": self.cycle.is_some(),
            "pending_work": volume.gc_work().wrapping_sub(self.completed),
            "last_report": self.last,
            "error": self.error,
        })
    }

    pub(crate) fn append_issue(&self, value: &mut Value) {
        if let (Some(message), Some(issues)) = (
            &self.error,
            value.get_mut("issues").and_then(Value::as_array_mut),
        ) {
            issues.push(json!({"subject": "storage/gc", "message": message}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synap_store::{CommitBatch, MasterCustody, MAIN_ROOT};

    #[test]
    fn a_released_replay_root_triggers_collection_without_an_idle_gap() {
        let dir = tempfile::tempdir().unwrap();
        let volume = Volume::create(&dir.path().join("volume"), MasterCustody::Embedded)
            .unwrap()
            .volume;
        let now = Instant::now();
        let mut gc = Scheduler::new(now);
        let replay = volume.fork_replay_root("interrupted").unwrap();
        let block = synap_core::Block {
            header: synap_core::BlockHeader {
                entity_id: synap_core::EntityId::new(),
                parents: vec![],
                schema_id: synap_core::SchemaId::parse("test/item").unwrap(),
                schema_version: synap_core::BlockHash::ZERO,
                hlc: synap_core::Hlc {
                    physical_ms: 1,
                    logical: 0,
                    node_id: 1,
                },
                author: None,
                is_tombstone: false,
            },
            payload: b"never published".to_vec(),
        };
        let hash = block.hash().unwrap();
        volume
            .commit(&replay, None, CommitBatch::of_blocks(vec![block]))
            .unwrap();
        assert!(volume
            .view(&replay)
            .unwrap()
            .block(&hash)
            .unwrap()
            .is_some());
        volume.reclaim_replay_roots().unwrap();
        for _ in 0..16 {
            if gc.tick(&volume, now, false) != Some(Duration::ZERO) {
                break;
            }
        }
        assert_eq!(gc.last.unwrap().blocks_removed, 1);
        assert!(volume
            .view(MAIN_ROOT)
            .unwrap()
            .block(&hash)
            .unwrap()
            .is_none());
        assert_eq!(gc.tick(&volume, now, true), None);
    }

    #[test]
    fn busy_deadline_and_failures_do_not_lose_work_or_spin() {
        let dir = tempfile::tempdir().unwrap();
        let volume = Volume::create(&dir.path().join("volume"), MasterCustody::Embedded)
            .unwrap()
            .volume;
        let now = Instant::now();
        let mut gc = Scheduler::new(now);
        assert_eq!(gc.tick(&volume, now, false), Some(IDLE));
        let due = now + MAX_DELAY;
        assert_eq!(gc.tick(&volume, due, false), Some(Duration::ZERO));
        gc.cycle = None;
        gc.record(Err(StoreError::CorruptValue), due);
        let mut meta = json!({"issues": []});
        gc.append_issue(&mut meta);
        assert_eq!(meta["issues"][0]["subject"], "storage/gc");
        assert_eq!(gc.tick(&volume, due, true), Some(IDLE));
        while gc.tick(&volume, due + IDLE, false) == Some(Duration::ZERO) {}
        assert!(gc.last.is_some());
        assert!(gc.error.is_none());
        // Nothing left: no timer, however much time passes.
        assert_eq!(gc.tick(&volume, due + MAX_DELAY, true), None);
        assert_eq!(gc.tick(&volume, due + MAX_DELAY * 1000, false), None);
        volume
            .commit(MAIN_ROOT, None, CommitBatch::default())
            .unwrap();
        let draft = volume.open_draft(1).unwrap();
        volume.discard_draft(&draft).unwrap();
        assert_eq!(gc.tick(&volume, due + IDLE, true), Some(Duration::ZERO));
    }
}
