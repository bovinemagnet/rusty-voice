//! Bounded background workers communicating with the desktop controller over
//! non-blocking channels so the library and practice UI stay responsive during
//! offline separation, melody tracking, folder import scanning, and audio decoding
//! (LIB-01..03, Section 8).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use rusty_voice_analysis::{
    AnalysisError, AnalysisMethod, AnalysisResult, SeparatedStems, SongAnalyzer,
};
use rusty_voice_library::{DecodeError, StemCache, decode_audio_file_cancellable, scan_paths};

use crate::ports::{
    AnalysisRequest, DecodeRequest, ImportRequest, SaveTakeRequest, WorkerEvent, WorkerPort,
    WorkerSubmitError,
};

/// Bounded request queue capacity for offline song analysis.
pub const ANALYSIS_QUEUE_BOUND: usize = 8;
/// Bounded request queue capacity for decode I/O work, and for imports.
pub const IO_QUEUE_BOUND: usize = 16;
/// Shortest time between two groups of files from one import (Plan 16).
const IMPORT_GROUP_INTERVAL: Duration = Duration::from_millis(250);
/// Bounded event queue capacity back to the controller.
pub const WORKER_EVENT_BOUND: usize = 256;

enum IoRequest {
    Decode(DecodeRequest),
    SaveTake(SaveTakeRequest),
}

/// Production background worker pool with one analysis thread, one import thread and one
/// I/O thread (playback decoding + saving takes), bounded channels, cooperative
/// cancellation (including during decoding), shared stem-cache budget
/// configuration, and deadlock-free bounded shutdown.
pub struct BackgroundWorker {
    analysis_method: AnalysisMethod,
    analysis_tx: Option<Sender<AnalysisRequest>>,
    io_tx: Option<Sender<IoRequest>>,
    import_tx: Option<Sender<ImportRequest>>,
    ev_rx: Option<Receiver<WorkerEvent>>,
    shutdown_flag: Arc<AtomicBool>,
    cache_budget_bytes: Arc<AtomicU64>,
    analysis_handle: Option<JoinHandle<()>>,
    io_handle: Option<JoinHandle<()>>,
    import_handle: Option<JoinHandle<()>>,
}

impl BackgroundWorker {
    pub fn spawn(stem_cache: StemCache) -> Self {
        Self::spawn_with_bounds(stem_cache, WORKER_EVENT_BOUND)
    }

    /// Spawns workers with an explicit bounded event channel capacity (used by tests
    /// to verify bounded deadlock-free shutdown when the event channel is saturated).
    pub fn spawn_with_bounds(stem_cache: StemCache, event_bound: usize) -> Self {
        Self::spawn_with_analyzer(stem_cache, event_bound, SongAnalyzer::default())
    }

    /// Spawns workers that analyse with `analyzer`.
    pub fn spawn_with_analyzer(
        stem_cache: StemCache,
        event_bound: usize,
        analyzer: SongAnalyzer,
    ) -> Self {
        let analysis_method = analyzer.method();
        let (analysis_tx, analysis_rx) = bounded::<AnalysisRequest>(ANALYSIS_QUEUE_BOUND);
        let (io_tx, io_rx) = bounded::<IoRequest>(IO_QUEUE_BOUND);
        let (import_tx, import_rx) = bounded::<ImportRequest>(IO_QUEUE_BOUND);
        let (ev_tx, ev_rx) = bounded::<WorkerEvent>(event_bound.max(1));
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let cache_budget_bytes = Arc::new(AtomicU64::new(stem_cache.budget_bytes()));

        let a_ev_tx = ev_tx.clone();
        let a_shutdown = Arc::clone(&shutdown_flag);
        let a_budget = Arc::clone(&cache_budget_bytes);
        let mut a_cache = stem_cache;
        let analysis_handle = thread::Builder::new()
            .name("rusty-voice-analysis-worker".into())
            .spawn(move || {
                while let Ok(req) = analysis_rx.recv() {
                    if a_shutdown.load(Ordering::Acquire) || req.cancel_flag.load(Ordering::Acquire)
                    {
                        let _ = a_ev_tx.send(WorkerEvent::AnalysisCancelled {
                            job_id: req.job_id,
                            track_id: req.track_id,
                        });
                        continue;
                    }

                    let decoded = match decode_audio_file_cancellable(&req.source_path, || {
                        a_shutdown.load(Ordering::Acquire)
                            || req.cancel_flag.load(Ordering::Acquire)
                    }) {
                        Ok(d) => d,
                        Err(DecodeError::Cancelled) => {
                            let _ = a_ev_tx.send(WorkerEvent::AnalysisCancelled {
                                job_id: req.job_id,
                                track_id: req.track_id,
                            });
                            continue;
                        }
                        Err(e) => {
                            if a_ev_tx
                                .send(WorkerEvent::AnalysisFailed {
                                    job_id: req.job_id,
                                    track_id: req.track_id,
                                    error: e.to_string(),
                                })
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        }
                    };

                    if a_shutdown.load(Ordering::Acquire) || req.cancel_flag.load(Ordering::Acquire)
                    {
                        let _ = a_ev_tx.send(WorkerEvent::AnalysisCancelled {
                            job_id: req.job_id,
                            track_id: req.track_id,
                        });
                        continue;
                    }

                    let tid = req.track_id.clone();
                    let job_id = req.job_id;
                    let tx_prog = a_ev_tx.clone();
                    let mut last_reported: f32 = -1.0;

                    let combined_cancel = Arc::new(AtomicBool::new(
                        a_shutdown.load(Ordering::Acquire)
                            || req.cancel_flag.load(Ordering::Acquire),
                    ));
                    let req_cancel_ref = Arc::clone(&req.cancel_flag);
                    let shutdown_ref = Arc::clone(&a_shutdown);
                    let combined_for_cb = Arc::clone(&combined_cancel);

                    let analysis_out: Result<
                        (AnalysisResult, Option<SeparatedStems>),
                        AnalysisError,
                    > = analyzer.analyze_stereo_cancellable(
                        &decoded.stereo_interleaved,
                        decoded.sample_rate_hz,
                        req.mode,
                        &combined_cancel,
                        |p| {
                            if shutdown_ref.load(Ordering::Acquire)
                                || req_cancel_ref.load(Ordering::Acquire)
                            {
                                combined_for_cb.store(true, Ordering::Release);
                            }
                            if (p - last_reported).abs() >= 0.02 || p >= 1.0 {
                                last_reported = p;
                                let _ = tx_prog.try_send(WorkerEvent::AnalysisProgress {
                                    job_id,
                                    track_id: tid.clone(),
                                    progress: p,
                                });
                            }
                        },
                    );

                    let (result, stems_opt) = match analysis_out {
                        Ok(pair) => pair,
                        Err(AnalysisError::Cancelled) => {
                            let _ = a_ev_tx.send(WorkerEvent::AnalysisCancelled {
                                job_id: req.job_id,
                                track_id: req.track_id,
                            });
                            continue;
                        }
                        Err(e) => {
                            if a_ev_tx
                                .send(WorkerEvent::AnalysisFailed {
                                    job_id: req.job_id,
                                    track_id: req.track_id,
                                    error: e.to_string(),
                                })
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        }
                    };

                    if a_shutdown.load(Ordering::Acquire) || req.cancel_flag.load(Ordering::Acquire)
                    {
                        let _ = a_ev_tx.send(WorkerEvent::AnalysisCancelled {
                            job_id: req.job_id,
                            track_id: req.track_id,
                        });
                        continue;
                    }

                    a_cache.set_budget_bytes(a_budget.load(Ordering::Acquire));
                    let stem_cache_path = stems_opt.and_then(|stems| {
                        a_cache
                            .save_stems(&req.content_hash, &stems)
                            .ok()
                            .map(|p| p.to_string_lossy().to_string())
                    });

                    if a_ev_tx
                        .send(WorkerEvent::AnalysisCompleted {
                            job_id: req.job_id,
                            track_id: req.track_id,
                            result: Box::new(result),
                            stem_cache_path,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .expect("failed to spawn analysis worker");

        // Imports have their own thread, so a song can be loaded during a long scan.
        let i_ev_tx = ev_tx.clone();
        let i_shutdown = Arc::clone(&shutdown_flag);
        let import_handle = thread::Builder::new()
            .name("rusty-voice-import-worker".into())
            .spawn(move || {
                while let Ok(req) = import_rx.recv() {
                    run_import(&req, &i_shutdown, &i_ev_tx);
                }
            })
            .expect("failed to spawn import worker");

        let io_shutdown = Arc::clone(&shutdown_flag);
        let io_handle = thread::Builder::new()
            .name("rusty-voice-io-worker".into())
            .spawn(move || {
                while let Ok(req) = io_rx.recv() {
                    // On exit the queue is emptied without doing the work, except that the
                    // recording of a pass already saved is still written (Plan 14).
                    if io_shutdown.load(Ordering::Acquire) && !matches!(req, IoRequest::SaveTake(_))
                    {
                        continue;
                    }
                    match req {
                        IoRequest::SaveTake(save) => {
                            let _ = ev_tx.send(save.run());
                        }
                        IoRequest::Decode(dreq) => {
                            if dreq.cancel_flag.load(Ordering::Acquire) {
                                let _ = ev_tx.try_send(WorkerEvent::DecodeCancelled {
                                    request_id: dreq.request_id,
                                    track_id: dreq.track_id,
                                });
                                continue;
                            }
                            match decode_audio_file_cancellable(&dreq.source_path, || {
                                io_shutdown.load(Ordering::Acquire)
                                    || dreq.cancel_flag.load(Ordering::Acquire)
                            }) {
                                Ok(decoded) => {
                                    if dreq.cancel_flag.load(Ordering::Acquire)
                                        || io_shutdown.load(Ordering::Acquire)
                                    {
                                        let _ = ev_tx.try_send(WorkerEvent::DecodeCancelled {
                                            request_id: dreq.request_id,
                                            track_id: dreq.track_id,
                                        });
                                    } else if ev_tx
                                        .send(WorkerEvent::DecodeCompleted {
                                            request_id: dreq.request_id,
                                            track_id: dreq.track_id,
                                            decoded: Box::new(decoded),
                                            seek_sec: dreq.seek_sec,
                                        })
                                        .is_err()
                                    {
                                        continue;
                                    }
                                }
                                Err(DecodeError::Cancelled) => {
                                    let _ = ev_tx.try_send(WorkerEvent::DecodeCancelled {
                                        request_id: dreq.request_id,
                                        track_id: dreq.track_id,
                                    });
                                }
                                Err(e) => {
                                    if ev_tx
                                        .send(WorkerEvent::DecodeFailed {
                                            request_id: dreq.request_id,
                                            track_id: dreq.track_id,
                                            error: e.to_string(),
                                        })
                                        .is_err()
                                    {
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .expect("failed to spawn io worker");

        Self {
            analysis_method,
            analysis_tx: Some(analysis_tx),
            io_tx: Some(io_tx),
            import_tx: Some(import_tx),
            ev_rx: Some(ev_rx),
            shutdown_flag,
            cache_budget_bytes,
            analysis_handle: Some(analysis_handle),
            io_handle: Some(io_handle),
            import_handle: Some(import_handle),
        }
    }
}

/// Scans for one import, reporting files in groups and then how it ended.
fn run_import(req: &ImportRequest, shutdown: &AtomicBool, ev_tx: &Sender<WorkerEvent>) {
    let request_id = req.request_id;
    let stopped = || shutdown.load(Ordering::Acquire) || req.cancel_flag.load(Ordering::Acquire);
    let mut last_sent: Option<Instant> = None;
    let rest = scan_paths(&req.paths, stopped, |found| {
        if last_sent.is_some_and(|at| at.elapsed() < IMPORT_GROUP_INTERVAL) {
            return;
        }
        let batch = std::mem::take(found);
        match ev_tx.try_send(WorkerEvent::ImportProgress { request_id, batch }) {
            // The events are not being read: these files go with the next group.
            Err(TrySendError::Full(WorkerEvent::ImportProgress { batch, .. })) => *found = batch,
            _ => last_sent = Some(Instant::now()),
        }
    });
    // Waits for room, because the controller needs to know that the import has ended.
    let _ = ev_tx.send(if stopped() {
        WorkerEvent::ImportCancelled { request_id }
    } else {
        WorkerEvent::ImportCompleted {
            request_id,
            batch: rest,
        }
    });
}

impl WorkerPort for BackgroundWorker {
    fn analysis_method(&self) -> AnalysisMethod {
        self.analysis_method.clone()
    }

    fn submit_analysis(&self, req: AnalysisRequest) -> Result<(), WorkerSubmitError> {
        let Some(tx) = &self.analysis_tx else {
            return Err(WorkerSubmitError::Disconnected);
        };
        tx.try_send(req).map_err(|e| match e {
            TrySendError::Full(_) => WorkerSubmitError::QueueFull,
            TrySendError::Disconnected(_) => WorkerSubmitError::Disconnected,
        })
    }

    fn submit_import(&self, req: ImportRequest) -> Result<(), WorkerSubmitError> {
        let Some(tx) = &self.import_tx else {
            return Err(WorkerSubmitError::Disconnected);
        };
        tx.try_send(req).map_err(|e| match e {
            TrySendError::Full(_) => WorkerSubmitError::QueueFull,
            TrySendError::Disconnected(_) => WorkerSubmitError::Disconnected,
        })
    }

    fn submit_decode(&self, req: DecodeRequest) -> Result<(), WorkerSubmitError> {
        let Some(tx) = &self.io_tx else {
            return Err(WorkerSubmitError::Disconnected);
        };
        tx.try_send(IoRequest::Decode(req)).map_err(|e| match e {
            TrySendError::Full(_) => WorkerSubmitError::QueueFull,
            TrySendError::Disconnected(_) => WorkerSubmitError::Disconnected,
        })
    }

    fn submit_save_take(&self, req: SaveTakeRequest) -> Result<(), WorkerSubmitError> {
        let Some(tx) = &self.io_tx else {
            return Err(WorkerSubmitError::Disconnected);
        };
        tx.try_send(IoRequest::SaveTake(req)).map_err(|e| match e {
            TrySendError::Full(_) => WorkerSubmitError::QueueFull,
            TrySendError::Disconnected(_) => WorkerSubmitError::Disconnected,
        })
    }

    fn poll_events(&self) -> Vec<WorkerEvent> {
        let mut out = Vec::new();
        if let Some(rx) = &self.ev_rx {
            while let Ok(ev) = rx.try_recv() {
                out.push(ev);
            }
        }
        out
    }

    fn update_cache_budget(&self, budget_bytes: u64) {
        self.cache_budget_bytes
            .store(budget_bytes, Ordering::Release);
    }
}

impl Drop for BackgroundWorker {
    fn drop(&mut self) {
        self.shutdown_flag.store(true, Ordering::Release);
        // Disconnect both request senders AND the event receiver BEFORE joining so
        // any worker blocked in a bounded `ev_tx.send(...)` unblocks immediately.
        self.analysis_tx.take();
        self.io_tx.take();
        self.import_tx.take();
        self.ev_rx.take();
        if let Some(h) = self.analysis_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.io_handle.take() {
            let _ = h.join();
        }
        if let Some(h) = self.import_handle.take() {
            let _ = h.join();
        }
    }
}
