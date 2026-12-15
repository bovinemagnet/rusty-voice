//! Background song-analysis worker thread communicating with the desktop UI
//! over bounded non-blocking channels so the library and practice UI stay at 60 fps
//! during offline separation and melody tracking (LIB-03, Section 8).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, unbounded};
use rusty_voice_analysis::{AnalysisInputMode, AnalysisResult, SeparatedStems, SongAnalyzer};
use rusty_voice_library::{StemCache, decode_audio_file};

pub struct AnalysisRequest {
    pub track_id: String,
    pub source_path: PathBuf,
    pub content_hash: String,
    pub mode: AnalysisInputMode,
    pub cancel_flag: Arc<AtomicBool>,
}

pub enum AnalysisWorkerEvent {
    Progress {
        track_id: String,
        progress: f32,
    },
    Completed {
        track_id: String,
        result: Box<AnalysisResult>,
        stem_cache_path: Option<String>,
    },
    Failed {
        track_id: String,
        error: String,
    },
    Cancelled {
        track_id: String,
    },
}

pub struct AnalysisWorker {
    req_tx: Sender<AnalysisRequest>,
    ev_rx: Receiver<AnalysisWorkerEvent>,
    handle: Option<JoinHandle<()>>,
}

impl AnalysisWorker {
    pub fn spawn(stem_cache: StemCache) -> Self {
        let (req_tx, req_rx) = unbounded::<AnalysisRequest>();
        let (ev_tx, ev_rx) = unbounded::<AnalysisWorkerEvent>();
        let handle = thread::Builder::new()
            .name("rusty-voice-analysis-worker".into())
            .spawn(move || {
                let analyzer = SongAnalyzer::default();
                while let Ok(req) = req_rx.recv() {
                    if req.cancel_flag.load(Ordering::Acquire) {
                        let _ = ev_tx.send(AnalysisWorkerEvent::Cancelled {
                            track_id: req.track_id,
                        });
                        continue;
                    }
                    let decoded = match decode_audio_file(&req.source_path) {
                        Ok(d) => d,
                        Err(e) => {
                            let _ = ev_tx.send(AnalysisWorkerEvent::Failed {
                                track_id: req.track_id,
                                error: e.to_string(),
                            });
                            continue;
                        }
                    };
                    if req.cancel_flag.load(Ordering::Acquire) {
                        let _ = ev_tx.send(AnalysisWorkerEvent::Cancelled {
                            track_id: req.track_id,
                        });
                        continue;
                    }

                    let tid = req.track_id.clone();
                    let tx_prog = ev_tx.clone();
                    let (result, stems_opt): (AnalysisResult, Option<SeparatedStems>) = analyzer
                        .analyze_stereo(
                            &decoded.stereo_interleaved,
                            decoded.sample_rate_hz,
                            req.mode,
                            |p| {
                                let _ = tx_prog.send(AnalysisWorkerEvent::Progress {
                                    track_id: tid.clone(),
                                    progress: p,
                                });
                            },
                        );

                    if req.cancel_flag.load(Ordering::Acquire) {
                        let _ = ev_tx.send(AnalysisWorkerEvent::Cancelled {
                            track_id: req.track_id,
                        });
                        continue;
                    }

                    let stem_cache_path = stems_opt.and_then(|stems| {
                        stem_cache
                            .save_stems(&req.content_hash, &stems)
                            .ok()
                            .map(|p| p.to_string_lossy().to_string())
                    });

                    let _ = ev_tx.send(AnalysisWorkerEvent::Completed {
                        track_id: req.track_id,
                        result: Box::new(result),
                        stem_cache_path,
                    });
                }
            })
            .expect("failed to spawn analysis worker");

        Self {
            req_tx,
            ev_rx,
            handle: Some(handle),
        }
    }

    pub fn submit(&self, req: AnalysisRequest) {
        let _ = self.req_tx.send(req);
    }

    pub fn poll_events(&self) -> Vec<AnalysisWorkerEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.ev_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for AnalysisWorker {
    fn drop(&mut self) {
        // Closing channel ends worker loop cleanly.
        let (dummy_tx, _) = unbounded();
        self.req_tx = dummy_tx;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
