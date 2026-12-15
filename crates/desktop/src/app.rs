//! Central desktop application state coordinating the Library DB, AudioEngine,
//! Background Analysis Worker, Practice Session, Melody Editor, and Views.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use chrono::Utc;
use egui::Context;
use rusty_voice_analysis::{
    AnalysisInputMode, AnalysisQueue, MelodyEditor, MelodyRevision, ReanalysisReview,
};
use rusty_voice_audio::{
    AudioCommand, AudioEngine, AudioEvent, AudioTelemetry, DeviceInventory, MicStatus,
};
use rusty_voice_library::{
    AttemptRecord, CalibrationRecord, LibraryDb, LibraryFilter, LibrarySort, PracticePreset,
    StemCache, TrackAnalysisStatus, TrackListItem, TrackRecord, decode_audio_file, import_paths,
    rescan_library,
};
use rusty_voice_scoring::{
    AttemptFault, Difficulty, NoteEvent, PhraseScoreSummary, PitchFrame, RangeExerciseState,
    ScoringConfig, SingerProfile, SingerSample, VocalRange, compute_fit_summary,
    compute_range_summary, detect_playback_leakage, parse_note_name, score_phrase,
};
use rusty_voice_transport::{AudioSource, LoopRegion, PracticeMode};
use uuid::Uuid;

use crate::piano_roll::{PianoRollViewState, TracePoint};
use crate::worker::{AnalysisRequest, AnalysisWorker, AnalysisWorkerEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Library,
    Practice,
    Profile,
    Audio,
}

pub struct RustyVoiceApp {
    pub active_tab: ActiveTab,
    pub db: LibraryDb,
    pub stem_cache: StemCache,
    pub audio: AudioEngine,
    pub analysis_worker: AnalysisWorker,
    pub analysis_queue: AnalysisQueue,
    pub cancel_flags: HashMap<String, Arc<AtomicBool>>,

    // Cached library & profile state
    pub profiles: Vec<SingerProfile>,
    pub active_profile_id: String,
    pub track_items: Vec<TrackListItem>,
    pub selected_track_id: Option<String>,
    pub library_filter: LibraryFilter,
    pub library_sort: LibrarySort,
    pub import_analysis_mode: AnalysisInputMode,
    pub status_banner: Option<String>,
    pub import_failures: Vec<String>,

    // Active practice session
    pub loaded_track: Option<TrackRecord>,
    pub loaded_analysis_id: Option<String>,
    pub loaded_revision: Option<MelodyRevision>,
    pub melody_editor: Option<MelodyEditor>,
    pub loaded_raw_contour: Vec<PitchFrame>,
    pub loaded_has_stems: bool,
    pub reanalysis_review: Option<(String, ReanalysisReview)>,
    pub show_melody_editor: bool,
    pub audition_vocal_only: bool,

    pub piano_roll: PianoRollViewState,
    pub overview_drag_anchor: Option<f64>,
    pub difficulty: Difficulty,
    pub active_loop: Option<LoopRegion>,
    pub count_in_enabled: bool,
    pub loop_preset_name: String,
    pub saved_presets: Vec<PracticePreset>,
    pub track_attempts: Vec<AttemptRecord>,

    // Live pass trace & scoring
    pub current_generation_id: u64,
    pub live_trace: Vec<TracePoint>,
    pub pass_samples: Vec<SingerSample>,
    pub pass_faults: Vec<AttemptFault>,
    pub last_score_summary: Option<PhraseScoreSummary>,
    pub playback_leakage_warning: bool,
    pub device_loss_banner: Option<String>,

    // Audio telemetry & device inventory
    pub devices: DeviceInventory,
    pub selected_output_id: Option<String>,
    pub selected_input_id: Option<String>,
    pub selected_input_channel: u16,
    pub telemetry: AudioTelemetry,
    pub calibration_status_msg: Option<String>,
    pub manual_offset_ms_ui: f64,
    pub monitoring_enabled_ui: bool,
    pub monitoring_gain_ui: f32,

    // Profile & guided range exercise UI state
    pub new_profile_name: String,
    pub manual_low_text: String,
    pub manual_high_text: String,
    pub range_exercise: Option<RangeExerciseState>,
    pub range_exercise_start_text: String,

    // Privacy / diagnostic controls
    pub cache_budget_mb: u64,
    pub confirm_delete_all: bool,
    pub last_diagnostic_preview: Option<String>,
}

impl RustyVoiceApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rusty-voice");
        let db_path = data_dir.join("library.sqlite");
        let cache_dir = data_dir.join("disposable_stem_cache");

        let db = LibraryDb::open(&db_path).unwrap_or_else(|_| {
            LibraryDb::open_in_memory().expect("failed to open fallback SQLite")
        });
        let stem_cache =
            StemCache::open(cache_dir, 512 * 1024 * 1024).expect("failed to initialize stem cache");

        // Ensure at least one default singer profile exists (range starts unset so skip works).
        let mut profiles = db.list_profiles().unwrap_or_default();
        if profiles.is_empty() {
            let default_profile = SingerProfile::new(Uuid::new_v4().to_string(), "Default Singer");
            let _ = db.upsert_profile(&default_profile);
            profiles.push(default_profile);
        }
        let active_profile_id = profiles[0].id.clone();

        // Restore any pending analysis jobs from prior run (LIB-03).
        let mut analysis_queue = AnalysisQueue::new(2);
        if let Ok(saved_jobs) = db.load_pending_queue_jobs() {
            for job in saved_jobs {
                analysis_queue.enqueue(job.track_id, job.track_title, job.mode, job.priority);
            }
        }
        analysis_queue.recover_after_restart();

        let audio = AudioEngine::spawn();
        let devices = audio.list_devices();
        let analysis_worker = AnalysisWorker::spawn(stem_cache.clone());

        let initial_telemetry = AudioTelemetry {
            playing: false,
            position_sec: 0.0,
            duration_sec: 0.0,
            generation_id: 1,
            count_in_active: false,
            reference_tone_active: false,
            semitone_shift: 0,
            mode: PracticeMode::SingAlong,
            guide_vocal_level: 1.0,
            master_volume: 0.85,
            mic_status: MicStatus::Inactive,
            input_rms: 0.0,
            input_peak: 0.0,
            input_clipped: false,
            latest_pitch: None,
            monitoring_enabled: false,
            monitoring_gain: 0.5,
            output_device_name: "Default Output".into(),
            output_sample_rate_hz: 48_000,
            output_likely_bluetooth: false,
            underrun_count: 0,
            overrun_count: 0,
            route_signature: None,
            calibrated: false,
            measured_offset_ms: 0.0,
            manual_offset_ms: 0.0,
        };

        let mut app = Self {
            active_tab: ActiveTab::Library,
            db,
            stem_cache,
            audio,
            analysis_worker,
            analysis_queue,
            cancel_flags: HashMap::new(),
            profiles,
            active_profile_id,
            track_items: Vec::new(),
            selected_track_id: None,
            library_filter: LibraryFilter::default(),
            library_sort: LibrarySort::BestFitDesc,
            import_analysis_mode: AnalysisInputMode::FullMix,
            status_banner: None,
            import_failures: Vec::new(),
            loaded_track: None,
            loaded_analysis_id: None,
            loaded_revision: None,
            melody_editor: None,
            loaded_raw_contour: Vec::new(),
            loaded_has_stems: false,
            reanalysis_review: None,
            show_melody_editor: false,
            audition_vocal_only: false,
            piano_roll: PianoRollViewState::default(),
            overview_drag_anchor: None,
            difficulty: Difficulty::Standard,
            active_loop: None,
            count_in_enabled: true,
            loop_preset_name: "Chorus Loop".into(),
            saved_presets: Vec::new(),
            track_attempts: Vec::new(),
            current_generation_id: 1,
            live_trace: Vec::new(),
            pass_samples: Vec::new(),
            pass_faults: Vec::new(),
            last_score_summary: None,
            playback_leakage_warning: false,
            device_loss_banner: None,
            devices,
            selected_output_id: None,
            selected_input_id: None,
            selected_input_channel: 0,
            telemetry: initial_telemetry,
            calibration_status_msg: None,
            manual_offset_ms_ui: 0.0,
            monitoring_enabled_ui: false,
            monitoring_gain_ui: 0.5,
            new_profile_name: String::new(),
            manual_low_text: "A2".into(),
            manual_high_text: "C4".into(),
            range_exercise: None,
            range_exercise_start_text: "G3".into(),
            cache_budget_mb: 512,
            confirm_delete_all: false,
            last_diagnostic_preview: None,
        };
        app.audio.send(AudioCommand::SetCountIn(true));
        app.refresh_library();
        app.sync_manual_range_fields();
        app
    }

    pub fn active_profile(&self) -> Option<&SingerProfile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.active_profile_id)
    }

    pub fn active_profile_mut(&mut self) -> Option<&mut SingerProfile> {
        self.profiles
            .iter_mut()
            .find(|p| p.id == self.active_profile_id)
    }

    pub fn sync_manual_range_fields(&mut self) {
        if let Some(r) = self.active_profile().and_then(|p| p.comfortable_range) {
            self.manual_low_text = rusty_voice_scoring::midi_to_note_name(r.low_midi);
            self.manual_high_text = rusty_voice_scoring::midi_to_note_name(r.high_midi);
        }
    }

    pub fn refresh_library(&mut self) {
        let comfortable = self.active_profile().and_then(|p| p.comfortable_range);
        let tracks = self.db.list_tracks().unwrap_or_default();
        let mut items = Vec::with_capacity(tracks.len());
        for t in tracks {
            let notes = self
                .db
                .get_latest_melody_revision(&t.id)
                .ok()
                .flatten()
                .map(|r| r.notes);
            let range_summary = notes.as_deref().map(compute_range_summary);
            let fit_summary = notes
                .as_deref()
                .zip(comfortable)
                .map(|(n, r)| compute_fit_summary(n, r));
            items.push(TrackListItem {
                track: t,
                range_summary,
                fit_summary,
            });
        }
        self.track_items = items;
    }

    pub fn enqueue_analysis(
        &mut self,
        track: &TrackRecord,
        mode: AnalysisInputMode,
        priority: u32,
    ) {
        let _ = self
            .db
            .set_track_analysis_status(&track.id, TrackAnalysisStatus::Queued);
        self.analysis_queue
            .enqueue(&track.id, &track.title, mode, priority);
        if let Some(job) = self
            .analysis_queue
            .jobs()
            .iter()
            .find(|j| j.track_id == track.id)
        {
            let _ = self.db.persist_queue_job(job);
        }
    }

    pub fn pump_analysis_queue(&mut self) {
        self.analysis_queue
            .set_practicing(self.active_tab == ActiveTab::Practice && self.telemetry.playing);
        while let Some(job) = self.analysis_queue.claim_next_pending() {
            let Ok(Some(track)) = self.db.get_track(&job.track_id) else {
                self.analysis_queue
                    .mark_failed(&job.track_id, "Track not found");
                continue;
            };
            let _ = self
                .db
                .set_track_analysis_status(&track.id, TrackAnalysisStatus::Analysing);
            let _ = self.db.persist_queue_job(&job);
            let flag = Arc::new(AtomicBool::new(false));
            self.cancel_flags
                .insert(track.id.clone(), Arc::clone(&flag));
            self.analysis_worker.submit(AnalysisRequest {
                track_id: track.id,
                source_path: PathBuf::from(track.source_path),
                content_hash: track.content_hash,
                mode: job.mode,
                cancel_flag: flag,
            });
        }
    }

    pub fn handle_import_paths(&mut self, paths: &[PathBuf]) {
        self.import_failures.clear();
        match import_paths(&self.db, paths) {
            Ok(report) => {
                for track in &report.imported {
                    self.enqueue_analysis(track, self.import_analysis_mode, 1);
                }
                for fail in &report.failures {
                    self.import_failures.push(format!(
                        "{}: {}",
                        fail.path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("file"),
                        fail.reason
                    ));
                }
                self.status_banner = Some(format!(
                    "Imported {} tracks ({} unchanged, {} unsupported ignored, {} failed).",
                    report.imported.len(),
                    report.skipped_unchanged,
                    report.ignored_unsupported,
                    report.failures.len()
                ));
                self.refresh_library();
            }
            Err(e) => {
                self.status_banner = Some(format!("Import error: {e}"));
            }
        }
    }

    pub fn run_rescan(&mut self) {
        match rescan_library(&self.db) {
            Ok((avail, missing)) => {
                self.status_banner = Some(format!(
                    "Library rescan complete: {avail} available, {missing} missing (records preserved)."
                ));
                self.refresh_library();
            }
            Err(e) => {
                self.status_banner = Some(format!("Rescan failed: {e}"));
            }
        }
    }

    /// Generates a built-in rights-cleared demo WAV vocal track so first-time
    /// users can immediately experience the full import -> analysis -> practice journey.
    pub fn create_and_import_demo_track(&mut self) {
        let dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rusty-voice")
            .join("demo_tracks");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("Demo_Vocal_Warmup_A3_to_D4.wav");

        let sr = 44_100_u32;
        let melody_secs: &[(f64, f64, f64)] = &[
            (0.8, 2.6, 220.0),   // A3
            (2.8, 4.6, 246.94),  // B3
            (4.8, 6.6, 261.63),  // C4
            (6.8, 8.6, 293.66),  // D4
            (8.8, 10.6, 261.63), // C4
            (10.8, 12.8, 220.0), // A3
        ];
        let total_frames = (13.5 * f64::from(sr)) as usize;
        let mut pcm_i16 = Vec::with_capacity(total_frames * 2);
        for i in 0..total_frames {
            let t = i as f64 / f64::from(sr);
            let mut vocal = 0.0_f64;
            for &(s, e, freq) in melody_secs {
                if t >= s && t <= e {
                    let env = ((t - s) / 0.04).min(1.0) * ((e - t) / 0.05).min(1.0);
                    let vib = 1.0 + 0.004 * (2.0 * std::f64::consts::PI * 5.2 * t).sin();
                    let w = 2.0 * std::f64::consts::PI * freq * vib * t;
                    vocal = env
                        * (0.55 * w.sin() + 0.25 * (2.0 * w).sin() + 0.12 * (3.0 * w).sin())
                        * 0.45;
                }
            }
            // Gentle stereo pad accompaniment panned left/right
            let pad_l = 0.08 * (2.0 * std::f64::consts::PI * 164.81 * t).sin();
            let pad_r = 0.08 * (2.0 * std::f64::consts::PI * 130.81 * t).sin();
            let l = ((vocal + pad_l).clamp(-0.98, 0.98) * f64::from(i16::MAX)) as i16;
            let r = ((vocal + pad_r).clamp(-0.98, 0.98) * f64::from(i16::MAX)) as i16;
            pcm_i16.push(l);
            pcm_i16.push(r);
        }

        if write_stereo_wav_i16(&path, sr, &pcm_i16).is_ok() {
            self.handle_import_paths(&[path]);
        }
    }

    /// Loads a track into the practice screen, prioritizing analysis if needed,
    /// optionally seeking to `seek_sec` with a short lead-in (LIB-04).
    pub fn open_track_for_practice(&mut self, track_id: &str, seek_sec: Option<f64>) {
        let Ok(Some(track)) = self.db.get_track(track_id) else {
            return;
        };
        if !track.available {
            self.status_banner = Some("Track file is missing. Use Relink File first.".into());
            return;
        }
        // Prioritize in queue if still pending (LIB-03).
        if self.analysis_queue.prioritize(&track.id)
            && let Some(job) = self
                .analysis_queue
                .jobs()
                .iter()
                .find(|j| j.track_id == track.id)
        {
            let _ = self.db.persist_queue_job(job);
        }

        match decode_audio_file(std::path::Path::new(&track.source_path)) {
            Ok(decoded) => {
                let mut src =
                    AudioSource::from_stereo(decoded.sample_rate_hz, decoded.stereo_interleaved);
                let mut has_stems = false;
                let mut raw_contour = Vec::new();
                let mut analysis_id = None;

                if let Ok(Some(stored)) = self.db.get_latest_analysis(&track.id) {
                    analysis_id = Some(stored.id.clone());
                    raw_contour = stored.result.contour.clone();
                    if let Some(stem_path) = stored.stem_cache_path.as_deref()
                        && let Ok(stems) = self.stem_cache.load_stems(
                            std::path::Path::new(stem_path),
                            &stored.result.separator_version,
                        )
                        && stems.vocal_mono.len() as i64 == src.total_frames()
                    {
                        src.vocal_stem_mono = Some(stems.vocal_mono);
                        src.accompaniment_stereo = Some(stems.accompaniment_stereo);
                        has_stems = true;
                    }
                }

                let revision = self.db.get_latest_melody_revision(&track.id).ok().flatten();
                let auto_notes = self
                    .db
                    .get_latest_analysis(&track.id)
                    .ok()
                    .flatten()
                    .map(|a| a.result.notes)
                    .unwrap_or_default();
                let editor = revision
                    .as_ref()
                    .map(|r| MelodyEditor::new(auto_notes, r.notes.clone()));

                self.audio.send(AudioCommand::LoadSource(src));
                if let Some(sec) = seek_sec {
                    self.audio
                        .send(AudioCommand::SeekSeconds((sec - 1.5).max(0.0)));
                }

                self.loaded_track = Some(track.clone());
                self.loaded_analysis_id = analysis_id;
                self.loaded_revision = revision;
                self.melody_editor = editor;
                self.loaded_raw_contour = raw_contour;
                self.loaded_has_stems = has_stems;
                self.audition_vocal_only = false;
                self.active_loop = None;
                self.live_trace.clear();
                self.pass_samples.clear();
                self.pass_faults.clear();
                self.last_score_summary = None;
                self.playback_leakage_warning = false;

                self.saved_presets = self
                    .db
                    .list_presets(&self.active_profile_id, &track.id)
                    .unwrap_or_default();
                self.track_attempts = self
                    .db
                    .list_attempts(&self.active_profile_id, &track.id)
                    .unwrap_or_default();

                // Apply saved preferred key if a preset exists.
                if let Some(first) = self.saved_presets.first() {
                    self.audio
                        .send(AudioCommand::SetSemitoneShift(first.semitone_shift));
                    self.difficulty = first.difficulty;
                }

                self.active_tab = ActiveTab::Practice;
                self.sync_mic_lifecycle();
            }
            Err(e) => {
                self.status_banner = Some(format!("Failed to open audio file: {e}"));
            }
        }
    }

    /// Starts or stops microphone capture strictly according to AUD-02:
    /// active only in Audio Setup, Range Exercise, or Sing-Along/Reduced-Vocal practice.
    pub fn sync_mic_lifecycle(&mut self) {
        let should_capture = match self.active_tab {
            ActiveTab::Audio => true,
            ActiveTab::Profile => self.range_exercise.as_ref().is_some_and(|e| e.active),
            ActiveTab::Practice => self.telemetry.mode != PracticeMode::ListenOnly,
            ActiveTab::Library => false,
        };
        if should_capture {
            if matches!(self.telemetry.mic_status, MicStatus::Inactive) {
                self.audio.send(AudioCommand::StartMicCapture);
            }
        } else if matches!(self.telemetry.mic_status, MicStatus::Active { .. }) {
            self.audio.send(AudioCommand::StopMicCapture);
        }
    }

    pub fn active_notes(&self) -> &[NoteEvent] {
        if let Some(ed) = &self.melody_editor {
            ed.notes()
        } else if let Some(rev) = &self.loaded_revision {
            &rev.notes
        } else {
            &[]
        }
    }

    /// Computes and optionally persists the score summary for the completed pass (SCO-01, HIS-01).
    pub fn finalize_pass_score(&mut self, persist: bool) {
        let notes = self.active_notes().to_vec();
        if notes.is_empty() {
            return;
        }
        let mut faults = self.pass_faults.clone();
        if matches!(self.telemetry.mic_status, MicStatus::Denied { .. })
            && !faults.contains(&AttemptFault::MicrophoneDenied)
        {
            faults.push(AttemptFault::MicrophoneDenied);
        }

        let phrase_window_sec = self
            .active_loop
            .filter(|l| l.enabled)
            .map(|l| (l.start_sec(), l.end_sec()));

        let summary = score_phrase(
            &notes,
            &self.pass_samples,
            ScoringConfig {
                difficulty: self.difficulty,
                semitone_shift: self.telemetry.semitone_shift,
                phrase_window_sec,
            },
            &faults,
        );

        if persist
            && !summary.unscored
            && summary.eligible_sec > 0.25
            && let (Some(track), Some(rev)) = (&self.loaded_track, &self.loaded_revision)
        {
            let attempt = AttemptRecord {
                id: Uuid::new_v4().to_string(),
                profile_id: self.active_profile_id.clone(),
                track_id: track.id.clone(),
                melody_revision_id: rev.id.clone(),
                semitone_shift: self.telemetry.semitone_shift,
                difficulty: self.difficulty,
                phrase_start_sec: phrase_window_sec.map(|(a, _)| a),
                phrase_end_sec: phrase_window_sec.map(|(_, b)| b),
                calibrated: self.telemetry.calibrated,
                completion_status: if summary.incomplete {
                    "incomplete".into()
                } else {
                    "completed".into()
                },
                summary: summary.clone(),
                created_at_utc: Utc::now().to_rfc3339(),
            };
            let _ = self.db.save_attempt(&attempt);
            self.track_attempts = self
                .db
                .list_attempts(&self.active_profile_id, &track.id)
                .unwrap_or_default();
        }

        self.last_score_summary = Some(summary);
    }

    pub fn save_current_melody_revision(&mut self) {
        let (Some(track), Some(analysis_id), Some(ed)) = (
            self.loaded_track.as_ref(),
            self.loaded_analysis_id.as_ref(),
            self.melody_editor.as_ref(),
        ) else {
            return;
        };
        let parent_id = self.loaded_revision.as_ref().map(|r| r.id.clone());
        let new_rev = ed.commit_revision(analysis_id, parent_id, Utc::now().to_rfc3339());
        if self.db.save_melody_revision(&track.id, &new_rev).is_ok() {
            self.loaded_revision = Some(new_rev);
            self.status_banner = Some(
                "Melody revision saved. Song range & fit recalculated; earlier attempts keep their original reference revision."
                    .into(),
            );
            self.refresh_library();
        }
    }

    fn poll_background_events(&mut self) {
        // 1. Poll offline analysis worker events.
        for ev in self.analysis_worker.poll_events() {
            match ev {
                AnalysisWorkerEvent::Progress { track_id, progress } => {
                    self.analysis_queue.update_progress(&track_id, progress);
                }
                AnalysisWorkerEvent::Completed {
                    track_id,
                    result,
                    stem_cache_path,
                } => {
                    let result = *result;
                    self.analysis_queue.mark_completed(&track_id);
                    self.cancel_flags.remove(&track_id);
                    let _ = self.db.remove_queue_job(&track_id);

                    // Check if existing user-edited revision requires review before replacing (ANA-04).
                    if let Ok(Some(existing_rev)) = self.db.get_latest_melody_revision(&track_id)
                        && existing_rev.user_modified
                    {
                        let review = ReanalysisReview::prepare(&existing_rev, result.notes.clone());
                        if review.requires_user_confirmation {
                            self.reanalysis_review = Some((track_id.clone(), review));
                            self.status_banner = Some(
                                "Reanalysis finished for an edited track — review before replacing your corrected targets."
                                    .into(),
                            );
                            self.refresh_library();
                            continue;
                        }
                    }

                    if let Ok((stored, rev)) =
                        self.db
                            .save_analysis(&track_id, &result, stem_cache_path.as_deref())
                        && self.loaded_track.as_ref().is_some_and(|t| t.id == track_id)
                    {
                        self.loaded_analysis_id = Some(stored.id);
                        self.loaded_raw_contour = result.contour;
                        self.melody_editor =
                            Some(MelodyEditor::new(result.notes, rev.notes.clone()));
                        self.loaded_revision = Some(rev);
                    }
                    self.refresh_library();
                }
                AnalysisWorkerEvent::Failed { track_id, error } => {
                    self.analysis_queue.mark_failed(&track_id, error);
                    self.cancel_flags.remove(&track_id);
                    let _ = self
                        .db
                        .set_track_analysis_status(&track_id, TrackAnalysisStatus::Failed);
                    self.refresh_library();
                }
                AnalysisWorkerEvent::Cancelled { track_id } => {
                    self.analysis_queue.cancel(&track_id);
                    self.cancel_flags.remove(&track_id);
                    let _ = self.db.remove_queue_job(&track_id);
                    let _ = self
                        .db
                        .set_track_analysis_status(&track_id, TrackAnalysisStatus::Unanalysed);
                    self.refresh_library();
                }
            }
        }

        self.pump_analysis_queue();

        // 2. Poll real-time audio events.
        for ev in self.audio.poll_events() {
            match ev {
                AudioEvent::Telemetry(tel) => {
                    let tel = *tel;
                    let prev_sig = self.telemetry.route_signature.clone();
                    let prev_gen = self.current_generation_id;
                    if tel.generation_id != prev_gen {
                        // New transport generation (seek/play/loop): flush stale trace & pass samples (PRA-01).
                        self.current_generation_id = tel.generation_id;
                        self.live_trace.clear();
                        self.pass_samples.clear();
                        self.pass_faults.clear();
                    }
                    // Auto-load saved calibration when device signature changes (AUD-03).
                    if tel.route_signature != prev_sig
                        && let Some(sig) = &tel.route_signature
                    {
                        if let Ok(Some(saved)) = self.db.load_calibration(sig) {
                            self.audio.send(AudioCommand::ApplyCalibration {
                                signature: saved.signature,
                                measured_offset_sec: saved.measured_offset_sec,
                                manual_offset_sec: saved.manual_offset_sec,
                            });
                            self.manual_offset_ms_ui = saved.manual_offset_sec * 1_000.0;
                            self.calibration_status_msg = Some(format!(
                                "Loaded saved calibration ({:.1} ms measured, {:.1} ms manual).",
                                saved.measured_offset_sec * 1_000.0,
                                saved.manual_offset_sec * 1_000.0
                            ));
                        } else if prev_sig.is_some() {
                            self.calibration_status_msg = Some(
                                "Route or sample rate changed — previous calibration invalidated. Re-run calibration."
                                    .into(),
                            );
                        }
                    }
                    self.telemetry = tel;
                }
                AudioEvent::PitchFrame(pt) => {
                    // Feed guided range exercise if active (PRO-02).
                    if let Some(ex) = self.range_exercise.as_mut()
                        && ex.active
                        && let Some(rusty_voice_scoring::RangeExerciseEvent::NoteConfirmed {
                            ..
                        }) = ex.feed_pitch(pt.estimate.freq_hz, pt.duration_sec)
                    {
                        ex.step_next_semitone();
                        self.audio.send(AudioCommand::TriggerReferenceTone {
                            midi: ex.current_target_midi,
                            duration_sec: 0.75,
                        });
                    }

                    // Record observed pitch on profile (never expands comfortable range, PRO-01).
                    if let Some(m) = pt.estimate.midi
                        && pt.estimate.confidence > 0.75
                        && let Some(prof) = self.active_profile_mut()
                    {
                        prof.record_observed_pitch(m);
                    }

                    // Discard late frames from earlier transport generations (Section 7.5).
                    if pt.generation_id != self.current_generation_id {
                        continue;
                    }

                    self.live_trace.push(TracePoint {
                        song_sec: pt.song_sec,
                        freq_hz: pt.estimate.freq_hz,
                        midi: pt.estimate.midi,
                        clipped: pt.estimate.clipped,
                    });
                    if self.live_trace.len() > 20_000 {
                        self.live_trace.drain(0..5_000);
                    }

                    if pt.scorable {
                        self.pass_samples.push(SingerSample {
                            time_sec: pt.song_sec,
                            duration_sec: pt.duration_sec,
                            freq_hz: pt.estimate.freq_hz,
                            input_valid: true,
                            clipped: pt.estimate.clipped,
                        });
                    } else if self.telemetry.mode == PracticeMode::ListenOnly
                        && self.telemetry.playing
                    {
                        // Check playback leakage during listen-only playback (Section 6).
                        self.pass_samples.push(SingerSample {
                            time_sec: pt.song_sec,
                            duration_sec: pt.duration_sec,
                            freq_hz: pt.estimate.freq_hz,
                            input_valid: true,
                            clipped: pt.estimate.clipped,
                        });
                        if self.pass_samples.len() >= 150
                            && self.pass_samples.len().is_multiple_of(50)
                            && detect_playback_leakage(
                                self.active_notes(),
                                &self.pass_samples,
                                self.telemetry.semitone_shift,
                            )
                        {
                            self.playback_leakage_warning = true;
                        }
                    }
                }
                AudioEvent::LoopPassCompleted {
                    completed_generation_id,
                    new_generation_id,
                } => {
                    if completed_generation_id == self.current_generation_id {
                        self.finalize_pass_score(true);
                    }
                    self.current_generation_id = new_generation_id;
                    self.live_trace.clear();
                    self.pass_samples.clear();
                    self.pass_faults.clear();
                }
                AudioEvent::CalibrationCompleted(res) => {
                    self.calibration_status_msg = Some(res.reason.clone());
                    if res.accepted
                        && let Some(sig) = self.telemetry.route_signature.clone()
                    {
                        let rec = CalibrationRecord {
                            signature: sig,
                            measured_offset_sec: res.measured_offset_sec,
                            manual_offset_sec: self.manual_offset_ms_ui / 1_000.0,
                            calibrated_at_utc: Utc::now().to_rfc3339(),
                        };
                        let _ = self.db.save_calibration(&rec);
                    }
                }
                AudioEvent::DeviceLost { reason } => {
                    // AUD-04: Pause scoring, mark attempt incomplete, disable monitoring, prompt for route.
                    self.pass_faults.push(AttemptFault::DeviceLoss);
                    self.finalize_pass_score(true);
                    self.live_trace.clear();
                    self.monitoring_enabled_ui = false;
                    self.device_loss_banner = Some(reason);
                    self.devices = self.audio.list_devices();
                }
            }
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &Context) {
        if ctx.egui_wants_keyboard_input() || self.active_tab != ActiveTab::Practice {
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(egui::Key::Space) {
                if self.telemetry.playing {
                    self.audio.send(AudioCommand::Pause);
                    self.finalize_pass_score(true);
                } else {
                    self.audio.send(AudioCommand::Play);
                }
            }
            if i.key_pressed(egui::Key::R) {
                self.audio.send(AudioCommand::RestartPhrase);
            }
            if i.key_pressed(egui::Key::ArrowLeft) {
                self.audio.send(AudioCommand::SeekSeconds(
                    (self.telemetry.position_sec - 2.0).max(0.0),
                ));
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                self.audio
                    .send(AudioCommand::SeekSeconds(self.telemetry.position_sec + 2.0));
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                let next = (self.telemetry.semitone_shift + 1).min(6);
                self.audio.send(AudioCommand::SetSemitoneShift(next));
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                let next = (self.telemetry.semitone_shift - 1).max(-6);
                self.audio.send(AudioCommand::SetSemitoneShift(next));
            }
            if i.key_pressed(egui::Key::L)
                && let Some(mut l) = self.active_loop
            {
                l.enabled = !l.enabled;
                self.active_loop = Some(l);
                self.audio.send(AudioCommand::SetLoopRegion(Some(l)));
            }
        });
    }

    fn handle_dropped_files(&mut self, ctx: &Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.handle_import_paths(&dropped);
        }
    }
}

impl eframe::App for RustyVoiceApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background_events();
        self.handle_dropped_files(&ctx);
        self.handle_keyboard_shortcuts(&ctx);

        // Request smooth ~60 fps repaints while playing, capturing, or analysing.
        if self.telemetry.playing
            || matches!(self.telemetry.mic_status, MicStatus::Active { .. })
            || self.analysis_queue.pending_count() > 0
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Apply high-contrast theme if toggled.
        if self.piano_roll.high_contrast {
            ctx.set_visuals(egui::Visuals::dark());
        }

        // Top Navigation Bar
        egui::Panel::top("top_nav").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Rusty Voice");
                ui.separator();

                let prev_tab = self.active_tab;
                ui.selectable_value(&mut self.active_tab, ActiveTab::Library, "Library");
                ui.selectable_value(&mut self.active_tab, ActiveTab::Practice, "Practice");
                ui.selectable_value(&mut self.active_tab, ActiveTab::Profile, "Profile & Range");
                ui.selectable_value(&mut self.active_tab, ActiveTab::Audio, "Audio & Privacy");
                if self.active_tab != prev_tab {
                    self.sync_mic_lifecycle();
                }

                ui.separator();
                // Accessibility quick toggles (Section 3)
                ui.checkbox(&mut self.piano_roll.reduced_motion, "Reduced Motion");
                ui.checkbox(&mut self.piano_roll.high_contrast, "High Contrast");

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Live microphone indicator (AUD-02)
                    match &self.telemetry.mic_status {
                        MicStatus::Active {
                            device_name,
                            channel,
                            ..
                        } => {
                            ui.colored_label(
                                egui::Color32::from_rgb(90, 235, 130),
                                format!("● MIC LIVE ({device_name} ch {})", channel + 1),
                            );
                        }
                        MicStatus::Denied { .. } => {
                            ui.colored_label(
                                egui::Color32::from_rgb(245, 110, 110),
                                "● MIC DENIED",
                            );
                        }
                        MicStatus::Inactive => {
                            ui.weak("○ Mic Off");
                        }
                    }

                    ui.separator();
                    let pending = self.analysis_queue.pending_count();
                    if pending > 0 {
                        ui.label(format!("Queue: {pending}"));
                        ui.separator();
                    }
                    if let Some(prof) = self.active_profile() {
                        let range_txt = prof
                            .comfortable_range
                            .map_or_else(|| "No range".into(), VocalRange::label);
                        ui.label(format!("Singer: {} ({range_txt})", prof.name));
                    }
                });
            });
        });

        // Persistent device-loss alert banner (AUD-04)
        if let Some(reason) = self.device_loss_banner.clone() {
            egui::Panel::top("device_loss_banner").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(255, 100, 100),
                        format!("Audio Route Interrupted: {reason}"),
                    );
                    if ui.button("Open Audio Setup").clicked() {
                        self.active_tab = ActiveTab::Audio;
                        self.sync_mic_lifecycle();
                    }
                    if ui.button("Dismiss").clicked() {
                        self.device_loss_banner = None;
                    }
                });
            });
        }

        // Reanalysis review modal when an edited track was reanalysed (ANA-04)
        if let Some((tid, review)) = self.reanalysis_review.clone() {
            egui::Window::new("Review Reanalysis vs Your Melody Edits (ANA-04)")
                .collapsible(false)
                .show(&ctx, |ui| {
                    ui.label(format!(
                        "This track has {} user-edited target(s). Choose how to apply the new automatic analysis:",
                        review.existing_user_edited_count
                    ));
                    ui.horizontal(|ui| {
                        if ui.button("Keep My Edits + Merge New Regions").clicked() {
                            if let Some(aid) = self.db.get_latest_analysis(&tid).ok().flatten().map(|a| a.id) {
                                let parent = self.db.get_latest_melody_revision(&tid).ok().flatten().map(|r| r.id);
                                let rev = MelodyRevision {
                                    id: Uuid::new_v4().to_string(),
                                    analysis_id: aid,
                                    parent_revision_id: parent,
                                    notes: review.merged_preserving_user_edits.clone(),
                                    user_modified: true,
                                    created_at_utc: Utc::now().to_rfc3339(),
                                };
                                let _ = self.db.save_melody_revision(&tid, &rev);
                            }
                            self.reanalysis_review = None;
                            self.refresh_library();
                        }
                        if ui.button("Replace All with New Automatic").clicked() {
                            if let Some(aid) = self.db.get_latest_analysis(&tid).ok().flatten().map(|a| a.id) {
                                let parent = self.db.get_latest_melody_revision(&tid).ok().flatten().map(|r| r.id);
                                let rev = MelodyRevision {
                                    id: Uuid::new_v4().to_string(),
                                    analysis_id: aid,
                                    parent_revision_id: parent,
                                    notes: review.proposed_automatic_notes.clone(),
                                    user_modified: false,
                                    created_at_utc: Utc::now().to_rfc3339(),
                                };
                                let _ = self.db.save_melody_revision(&tid, &rev);
                            }
                            self.reanalysis_review = None;
                            self.refresh_library();
                        }
                        if ui.button("Cancel (Keep Existing)").clicked() {
                            self.reanalysis_review = None;
                        }
                    });
                });
        }

        // Main Central Panel
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(banner) = self.status_banner.clone() {
                ui.horizontal(|ui| {
                    ui.label(&banner);
                    if ui.small_button("×").clicked() {
                        self.status_banner = None;
                    }
                });
                ui.separator();
            }

            match self.active_tab {
                ActiveTab::Library => crate::views_library::show_library_view(self, ui),
                ActiveTab::Practice => crate::views_practice::show_practice_view(self, ui),
                ActiveTab::Profile => crate::views_profile::show_profile_view(self, ui),
                ActiveTab::Audio => crate::views_audio::show_audio_view(self, ui),
            }
        });
    }
}

/// Helper to parse a manual range text pair (PRO-01).
pub fn parse_manual_range(low_str: &str, high_str: &str) -> Option<VocalRange> {
    let low = parse_note_name(low_str)?;
    let high = parse_note_name(high_str)?;
    VocalRange::new(low, high)
}

/// Writes a 16-bit PCM stereo WAV file for the built-in demo warmup track.
fn write_stereo_wav_i16(
    path: &std::path::Path,
    sample_rate_hz: u32,
    interleaved: &[i16],
) -> std::io::Result<()> {
    use std::io::Write;
    let data_bytes = (interleaved.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate_hz * 4;
    let mut f = std::fs::File::create(path)?;
    f.write_all(b"RIFF")?;
    f.write_all(&riff_size.to_le_bytes())?;
    f.write_all(b"WAVE")?;
    f.write_all(b"fmt ")?;
    f.write_all(&16_u32.to_le_bytes())?;
    f.write_all(&1_u16.to_le_bytes())?; // PCM
    f.write_all(&2_u16.to_le_bytes())?; // stereo
    f.write_all(&sample_rate_hz.to_le_bytes())?;
    f.write_all(&byte_rate.to_le_bytes())?;
    f.write_all(&4_u16.to_le_bytes())?; // block align
    f.write_all(&16_u16.to_le_bytes())?; // bits per sample
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    for &s in interleaved {
        f.write_all(&s.to_le_bytes())?;
    }
    Ok(())
}
