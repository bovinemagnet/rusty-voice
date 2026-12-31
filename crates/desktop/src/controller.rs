//! Framework-independent application controller orchestrating SQLite persistence,
//! audio commands/events, background workers, practice sessions, melody editing,
//! and singer profiles without requiring an OS window or audio hardware (Plan 1).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rusty_voice_analysis::{
    AnalysisInputMode, AnalysisJob, AnalysisJobState, AnalysisQueue, MelodyEditor, MelodyRevision,
    MidiPart, ReanalysisReview, read_midi_parts, removed_spans, write_midi,
};
use rusty_voice_audio::{AudioCommand, AudioEvent, AudioTelemetry, DeviceInventory, MicStatus};
use rusty_voice_library::db::DbError;
use rusty_voice_library::{
    AttemptRecord, AttemptSettingsSnapshot, CalibrationRecord, DecodedAudio, ImportFailure,
    LibraryDb, LibraryFilter, LibrarySort, PracticePreset, ReanalysisPublishMode,
    ScannedImportBatch, StemCache, TakeStore, TrackAnalysisStatus, TrackListItem, TrackRecord,
    UiPreferences, commit_scanned_batch, rescan_library,
};
use rusty_voice_scoring::{
    AttemptFault, Difficulty, MAX_OCTAVE_SHIFT, MIN_OCTAVE_SHIFT, NoteEvent, OnsetConfig,
    PhraseProgress, PhraseScoreSummary, PitchFrame, RangeExerciseState, ScoringConfig,
    ShiftEvaluation, SingerProfile, SingerSample, TempoLadder, VocalRange, WarmupEvent,
    WarmupState, compute_fit_summary, compute_range_summary, detect_playback_leakage,
    evaluate_shift, fastest_passing_speed, midi_to_note_name, parse_note_name, pitch_trend,
    score_onsets, score_phrase, timing_trend,
};
use rusty_voice_transport::{
    AudioSource, LoopRegion, MAX_PLAYBACK_SPEED, MIN_PLAYBACK_SPEED, PracticeMode,
};

use crate::piano_roll::{PianoRollViewState, TracePoint};
use crate::ports::{
    AnalysisRequest, AudioPort, ClockPort, DecodeRequest, FilePickerPort, ImportRequest,
    RfdFilePicker, SaveTakeRequest, SystemClock, WorkerEvent, WorkerPort,
};
use crate::worker::BackgroundWorker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Library,
    Practice,
    Profile,
    Audio,
}

/// What is asked about before a new analysis replaces a melody (ANA-04).
#[derive(Debug, Clone)]
pub enum MelodyReview {
    /// Corrections that can be merged with it. What was deleted is not all known if the
    /// analysis they were made to, or something before it, cannot be read.
    Corrected {
        review: ReanalysisReview,
        deletions_known: bool,
    },
    /// The saved melody cannot be read, so there is nothing to merge (Plan 43).
    Unreadable,
}

/// Explicit practice session lifecycle state (AUD-02/04, PRA-01..04, SCO-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    LoadingTrack,
    ListenOnly,
    CountIn,
    ActiveScoring,
    Paused,
    Interrupted,
}

/// What was asked for and waits for an answer: anything that would replace unsaved melody
/// edits (Plan 23), and every deletion of a track, profile, attempt or take.
enum AfterEdits {
    OpenTrack {
        track_id: String,
        decoded: DecodedAudio,
        seek_sec: Option<f64>,
    },
    ReopenAttempt(String),
    /// Closing the app (Plan 24).
    Close,
    /// Deleting a track, whether or not anything is unsaved (Plan 30).
    DeleteTrack(String),
    /// Deleting a profile (Plan 31).
    DeleteProfile(String),
    /// Deleting an attempt with its take, or only the take (Plan 36). `name` is how the list
    /// showed the attempt when this was asked for, as the list may change meanwhile.
    DeleteAttempt {
        id: String,
        name: String,
    },
    DeleteTake {
        id: String,
        name: String,
    },
    /// Deleting the active singer's attempts, or presets, for the open track that cannot be
    /// read (Plan 41). Holds how many there were when this was asked for.
    DeleteUnreadableAttempts(usize),
    DeleteUnreadablePresets(usize),
}

impl AfterEdits {
    /// Whether this still needs its own answer when a track asked for earlier has loaded.
    const fn needs_an_answer(&self) -> bool {
        matches!(
            self,
            Self::Close
                | Self::DeleteTrack(_)
                | Self::DeleteProfile(_)
                | Self::DeleteAttempt { .. }
                | Self::DeleteTake { .. }
                | Self::DeleteUnreadableAttempts(_)
                | Self::DeleteUnreadablePresets(_)
        )
    }
}

/// The singer there is before any is added, and after everything is deleted.
const DEFAULT_SINGER: &str = "Default Singer";

/// Offered as the manual range of a singer who has saved none.
const DEFAULT_LOW_NOTE: &str = "A2";
const DEFAULT_HIGH_NOTE: &str = "C4";

/// Shown on the Practice tab while passes are being recorded (AUD-02, Plan 14).
pub const TAKES_NOTICE: &str = "● Recording takes: each saved pass keeps its microphone audio.";

/// Space used by takes, for the privacy settings (Plan 14).
#[must_use]
pub fn takes_readout(bytes: u64) -> String {
    format!(
        "Keeps your microphone audio for each saved pass. Takes use {:.1} MiB.",
        bytes as f64 / (1024.0 * 1024.0)
    )
}

/// Marks a track in the list that an earlier version of the app analysed another way.
pub const OUTDATED_MARK: &str = "  · earlier analysis";
/// Says the same for the selected track.
pub const OUTDATED_NOTE: &str = "An earlier version of the app analysed this track. Analyse it again to use the current method.";

const ALL_DELETED: &str = "All local Rusty Voice data deleted.";
const TAKES_LEFT: &str =
    " Some recordings could not be deleted: look in the takes folder beside the library.";
const STEMS_LEFT: &str = " Some of the stem cache could not be cleared.";

/// How long a loop the loop button makes, where the song goes on for as long.
const USUAL_LOOP_SEC: f64 = 8.0;
/// Longest recording kept of one pass: about 58 MB in memory at 48 kHz (Plan 14).
const MAX_TAKE_SEC: usize = 600;
const TAKE_DROPPED: &str = "Some audio was missing, so this pass was saved without its recording.";
const TAKE_NOT_WRITTEN: &str = "This pass was saved without its recording";

/// Microphone audio of the pass being sung, held only while takes are recorded (Plan 14).
struct PassTake {
    sample_rate_hz: u32,
    /// Capture frame expected next, to notice missing samples.
    next_frame: i64,
    samples: Vec<i16>,
    has_gap: bool,
}

/// What an import has done so far (Plan 16).
#[derive(Clone, Copy, Default)]
struct ImportTotals {
    imported: usize,
    unchanged: usize,
    ignored: usize,
    failed: usize,
}

impl ImportTotals {
    fn add(&mut self, other: Self) {
        self.imported += other.imported;
        self.unchanged += other.unchanged;
        self.ignored += other.ignored;
        self.failed += other.failed;
    }

    fn summary(self) -> String {
        format!(
            "Imported {} tracks ({} unchanged, {} unsupported ignored, {} failed).",
            self.imported, self.unchanged, self.ignored, self.failed
        )
    }
}

/// An import the worker has not finished.
struct RunningImport {
    request_id: u64,
    cancel_flag: Arc<AtomicBool>,
    mode: AnalysisInputMode,
    totals: ImportTotals,
}

impl RunningImport {
    /// Told to stop, though the worker may still be reading a file.
    fn is_stopping(&self) -> bool {
        self.cancel_flag.load(Ordering::Acquire)
    }
}

pub struct AppController {
    pub active_tab: ActiveTab,
    pub session_state: SessionState,
    pub db: LibraryDb,
    pub stem_cache: StemCache,
    pub audio: Box<dyn AudioPort>,
    pub worker: Box<dyn WorkerPort>,
    pub clock: Box<dyn ClockPort>,
    pub file_picker: Box<dyn FilePickerPort>,
    pub demo_tracks_dir: Option<PathBuf>,

    pub analysis_queue: AnalysisQueue,
    pub cancel_flags: HashMap<String, Arc<AtomicBool>>,
    active_job_tokens: HashMap<String, u64>,
    next_job_id: u64,

    // Async I/O tracking (non-blocking imports & track decoding)
    next_io_request_id: u64,
    running_imports: Vec<RunningImport>,
    /// The last message an import showed; its count replaces only this (Plan 16).
    import_banner: Option<String>,
    active_decode_request: Option<(u64, String, Arc<AtomicBool>)>,
    pending_shift_after_decode: Option<i8>,
    pub loading_track_id: Option<String>,
    pub import_in_progress: bool,

    // Cached library & profile state
    pub profiles: Vec<SingerProfile>,
    pub active_profile_id: String,
    pub track_items: Vec<TrackListItem>,
    pub selected_track_id: Option<String>,
    pub library_filter: LibraryFilter,
    pub library_sort: LibrarySort,
    pub import_analysis_mode: AnalysisInputMode,
    pub status_banner: Option<String>,
    pub last_error: Option<String>,
    pub import_failures: Vec<String>,

    // Active practice session
    pub loaded_track: Option<TrackRecord>,
    pub loaded_analysis_id: Option<String>,
    pub loaded_revision: Option<MelodyRevision>,
    pub melody_editor: Option<MelodyEditor>,
    pub loaded_raw_contour: Vec<PitchFrame>,
    pub loaded_has_stems: bool,
    /// Length of the decoded song, which bounds the melody saved for it (Plan 13).
    pub loaded_duration_sec: f64,
    pub reanalysis_review: Option<(String, MelodyReview)>,
    /// Waits for the singer's answer (Plans 23 and 30).
    after_edits: Option<AfterEdits>,
    /// The singer has settled their edits and the app is to close, which the frontend does.
    pub close_confirmed: bool,
    pub show_melody_editor: bool,
    /// Parts of a chosen MIDI file waiting for the singer to pick one (Plan 13).
    pub midi_parts: Vec<MidiPart>,
    pub audition_vocal_only: bool,

    pub piano_roll: PianoRollViewState,
    pub overview_drag_anchor: Option<f64>,
    pub difficulty: Difficulty,
    pub active_loop: Option<LoopRegion>,
    pub count_in_enabled: bool,
    /// Requested playback speed (0.5–1.0 in 5% steps); engine telemetry reports the applied one.
    pub playback_speed: f64,
    /// Progressive tempo: step the speed up after each successful loop pass (PRD P1).
    pub progressive_tempo: bool,
    /// Octave the singer practises relative to the written melody (−1, 0, +1).
    /// Moves targets only; the engine keeps the key shift (Plan 11).
    pub octave_shift: i8,
    pub loop_preset_name: String,
    pub saved_presets: Vec<PracticePreset>,
    pub track_attempts: Vec<AttemptRecord>,
    /// How many of each could not be read, and so are missing from the lists (Plan 37).
    unreadable_presets: usize,
    unreadable_attempts: usize,

    // Live pass trace & scoring
    pub current_generation_id: u64,
    pub last_finalized_generation_id: Option<u64>,
    pub live_trace: Vec<TracePoint>,
    pub pass_samples: Vec<SingerSample>,
    /// Whether each saved pass keeps its recording; change it with `set_record_takes`.
    pub record_takes: bool,
    take_store: Option<TakeStore>,
    pass_take: Option<PassTake>,
    /// Attempts with a written take, so drawing the history reads no files.
    takes: HashSet<String>,
    takes_bytes: u64,
    /// Attempts whose take is being written.
    saving_takes: HashSet<String>,
    /// Analyses the worker has not yet reported as finished, failed or cancelled.
    running_analyses: HashSet<u64>,
    /// Problems found so far while deleting everything, until all work that was running
    /// at the time has ended.
    unfinished_deletion: Option<String>,
    /// Analyses that were running when everything was deleted.
    deleted_analyses: HashSet<u64>,
    /// The request reading the take to play, and its cancel flag.
    loading_take: Option<(u64, Arc<AtomicBool>)>,
    last_played_take: Option<String>,
    leakage_samples: Vec<SingerSample>,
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
    /// Scale warm-up generated from the comfortable range (Plan 12); never persisted.
    pub warmup: Option<WarmupState>,

    // Privacy / diagnostic controls
    pub cache_budget_mb: u64,
    pub confirm_delete_all: bool,
    pub last_diagnostic_preview: Option<String>,
}

impl AppController {
    /// Production constructor using local app-data SQLite, stem cache, CPAL audio,
    /// and bounded background worker threads.
    pub fn new_default() -> Self {
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rusty-voice");
        let cache_dir = data_dir.join("disposable_stem_cache");
        let (db, takes, startup_err) = open_storage(&data_dir);
        let stem_cache =
            StemCache::open(cache_dir, 512 * 1024 * 1024).expect("failed to initialize stem cache");
        let audio = Box::new(rusty_voice_audio::AudioEngine::spawn());
        let worker = Box::new(BackgroundWorker::spawn(stem_cache.clone()));
        let clock = Box::new(SystemClock);

        let mut ctrl = Self::new_with_ports(db, stem_cache, audio, worker, clock);
        if let Some(store) = takes {
            ctrl.use_take_store(store);
        }
        if startup_err.is_some() {
            ctrl.last_error = startup_err;
        }
        ctrl
    }

    /// Headless constructor with injectable ports for deterministic tests without
    /// hardware, OS windows, or user files (Plan 1).
    pub fn new_with_ports(
        db: LibraryDb,
        stem_cache: StemCache,
        audio: Box<dyn AudioPort>,
        worker: Box<dyn WorkerPort>,
        clock: Box<dyn ClockPort>,
    ) -> Self {
        let mut last_error = None;

        // Ensure at least one default singer profile exists (range starts unset so skip works).
        let mut profiles = match db.list_profiles() {
            Ok(p) => p,
            Err(e) => {
                last_error = Some(format!("Failed to load singer profiles: {e}"));
                Vec::new()
            }
        };
        if profiles.is_empty() {
            let default_profile = SingerProfile::new(clock.next_id(), DEFAULT_SINGER);
            if let Err(e) = db.upsert_profile(&default_profile) {
                last_error = Some(format!("Failed to persist default singer profile: {e}"));
            }
            profiles.push(default_profile);
        }
        let active_profile_id = profiles[0].id.clone();

        // Single-worker scheduler matches one analysis worker thread (Plan 3).
        let mut analysis_queue = AnalysisQueue::new(1);
        match db.load_pending_queue_jobs() {
            Ok(saved_jobs) => {
                for job in saved_jobs {
                    analysis_queue.enqueue(job.track_id, job.track_title, job.mode, job.priority);
                }
            }
            Err(e) => {
                last_error = Some(format!("Failed to load pending analysis queue: {e}"));
            }
        }
        analysis_queue.recover_after_restart();

        let devices = audio.list_devices();

        let initial_telemetry = AudioTelemetry {
            playing: false,
            position_sec: 0.0,
            duration_sec: 0.0,
            generation_id: 1,
            count_in_active: false,
            reference_tone_active: false,
            take_playing: false,
            semitone_shift: 0,
            playback_speed: 1.0,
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

        let cache_budget_mb = (stem_cache.budget_bytes() / (1024 * 1024)).max(16);

        // Restore persisted UI accessibility preferences (reduced motion, high contrast, label scale).
        let mut piano_roll = PianoRollViewState::default();
        if let Ok(prefs) = db.load_ui_preferences() {
            piano_roll.reduced_motion = prefs.reduced_motion;
            piano_roll.high_contrast = prefs.high_contrast;
            piano_roll.label_scale = prefs.label_scale.clamp(0.85, 1.5);
        }

        let mut ctrl = Self {
            active_tab: ActiveTab::Library,
            session_state: SessionState::Idle,
            db,
            stem_cache,
            audio,
            worker,
            clock,
            file_picker: Box::new(RfdFilePicker),
            demo_tracks_dir: None,
            analysis_queue,
            cancel_flags: HashMap::new(),
            active_job_tokens: HashMap::new(),
            next_job_id: 1,
            next_io_request_id: 1,
            running_imports: Vec::new(),
            import_banner: None,
            active_decode_request: None,
            pending_shift_after_decode: None,
            loading_track_id: None,
            import_in_progress: false,
            profiles,
            active_profile_id,
            track_items: Vec::new(),
            selected_track_id: None,
            library_filter: LibraryFilter::default(),
            library_sort: LibrarySort::BestFitDesc,
            import_analysis_mode: AnalysisInputMode::FullMix,
            status_banner: None,
            last_error,
            import_failures: Vec::new(),
            loaded_track: None,
            loaded_analysis_id: None,
            loaded_revision: None,
            melody_editor: None,
            loaded_raw_contour: Vec::new(),
            loaded_has_stems: false,
            loaded_duration_sec: 0.0,
            reanalysis_review: None,
            after_edits: None,
            close_confirmed: false,
            show_melody_editor: false,
            midi_parts: Vec::new(),
            audition_vocal_only: false,
            piano_roll,
            overview_drag_anchor: None,
            difficulty: Difficulty::Standard,
            active_loop: None,
            count_in_enabled: true,
            playback_speed: 1.0,
            progressive_tempo: false,
            octave_shift: 0,
            loop_preset_name: "Chorus Loop".into(),
            saved_presets: Vec::new(),
            track_attempts: Vec::new(),
            unreadable_presets: 0,
            unreadable_attempts: 0,
            current_generation_id: 1,
            last_finalized_generation_id: None,
            live_trace: Vec::new(),
            pass_samples: Vec::new(),
            record_takes: false,
            take_store: None,
            pass_take: None,
            takes: HashSet::new(),
            takes_bytes: 0,
            saving_takes: HashSet::new(),
            running_analyses: HashSet::new(),
            unfinished_deletion: None,
            deleted_analyses: HashSet::new(),
            loading_take: None,
            last_played_take: None,
            leakage_samples: Vec::new(),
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
            manual_low_text: DEFAULT_LOW_NOTE.into(),
            manual_high_text: DEFAULT_HIGH_NOTE.into(),
            range_exercise: None,
            range_exercise_start_text: "G3".into(),
            warmup: None,
            cache_budget_mb,
            confirm_delete_all: false,
            last_diagnostic_preview: None,
        };
        ctrl.audio.send(AudioCommand::SetCountIn(true));
        ctrl.refresh_library();
        // Restore any pending reanalysis review that survived an app restart (Plan 3 Slice 4).
        ctrl.show_next_review();
        ctrl.sync_manual_range_fields();
        ctrl
    }

    fn record_error(&mut self, context: &str, err: impl std::fmt::Display) {
        self.last_error = Some(format!("{context}: {err}"));
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    pub fn set_active_tab(&mut self, tab: ActiveTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.sync_mic_lifecycle();
        }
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
            self.manual_low_text = midi_to_note_name(r.low_midi);
            self.manual_high_text = midi_to_note_name(r.high_midi);
        }
    }

    /// Refreshes library items from SQLite; on read error, keeps the last good
    /// in-memory list and surfaces an actionable error instead of clearing it (Plan 1).
    /// Reads the whole library again, melodies included, which is slow for a large one.
    /// When only one track has changed, use `refresh_track`.
    pub fn refresh_library(&mut self) {
        let tracks = match self.db.list_tracks() {
            Ok(t) => t,
            Err(e) => {
                self.record_error("Failed to load library tracks", e);
                return;
            }
        };
        self.track_items = tracks.into_iter().map(|t| self.list_item(t)).collect();
    }

    /// Reads one track again and updates only its row (Plan 17).
    fn refresh_track(&mut self, track_id: &str) {
        let track = match self.db.get_track(track_id) {
            Ok(Some(t)) => t,
            Ok(None) => {
                self.track_items.retain(|i| i.track.id != track_id);
                return;
            }
            Err(e) => {
                self.record_error("Failed to load library track", e);
                return;
            }
        };
        match self.track_items.iter().position(|i| i.track.id == track_id) {
            Some(at) => self.track_items[at] = self.list_item(track),
            // The library could not be read earlier.
            None => self.refresh_library(),
        }
    }

    fn list_item(&mut self, track: TrackRecord) -> TrackListItem {
        let comfortable = self.active_profile().and_then(|p| p.comfortable_range);
        let notes = match self.db.get_latest_melody_revision(&track.id) {
            Ok(rev) => rev.map(|r| r.notes),
            Err(e) => {
                self.record_error("Failed to read melody revision", e);
                None
            }
        };
        let range_summary = notes.as_deref().map(compute_range_summary);
        let fit_summary = notes
            .as_deref()
            .zip(comfortable)
            .map(|(n, r)| compute_fit_summary(n, r));
        let outdated = match self.db.analysis_method(&track.id) {
            Ok(method) => method.and_then(|m| m.redo_mode(&self.worker.analysis_method())),
            Err(e) => {
                self.record_error("Failed to read how a track was analysed", e);
                None
            }
        };
        TrackListItem {
            track,
            range_summary,
            fit_summary,
            outdated,
        }
    }

    /// Stores a track's status and shows it in the list.
    fn set_track_status(
        &mut self,
        track_id: &str,
        status: TrackAnalysisStatus,
    ) -> Result<(), DbError> {
        self.db.set_track_analysis_status(track_id, status)?;
        if let Some(item) = self.track_items.iter_mut().find(|i| i.track.id == track_id) {
            item.track.analysis_status = status;
        }
        Ok(())
    }

    pub fn enqueue_analysis(
        &mut self,
        track: &TrackRecord,
        mode: AnalysisInputMode,
        priority: u32,
    ) {
        if let Err(e) = self.set_track_status(&track.id, TrackAnalysisStatus::Queued) {
            self.record_error("Failed to mark track as queued", e);
            return;
        }
        self.analysis_queue
            .enqueue(&track.id, &track.title, mode, priority);
        if let Some(job) = self
            .analysis_queue
            .jobs()
            .iter()
            .find(|j| j.track_id == track.id)
            && let Err(e) = self.db.persist_queue_job(job)
        {
            self.record_error("Failed to persist analysis queue job", e);
        }
    }

    /// The offer to analyse tracks again, or `None` when there are none to offer.
    #[must_use]
    pub fn outdated_notice(&self) -> Option<String> {
        let count = self.outdated_count();
        (count > 0).then(|| {
            format!(
                "{} {} analysed by an earlier version of the app.",
                counted(count, "track"),
                if count == 1 { "was" } else { "were" }
            )
        })
    }

    /// How many tracks [`Self::reanalyse_outdated`] would analyse again.
    #[must_use]
    pub fn outdated_count(&self) -> usize {
        self.outdated_tracks().count()
    }

    /// Tracks an earlier version of the app analysed another way, with the mode to use
    /// again. Leaves out those already queued, those whose file is missing, and an open one
    /// with an unsaved melody, which would only have to be asked about.
    fn outdated_tracks(&self) -> impl Iterator<Item = (&TrackRecord, AnalysisInputMode)> {
        let unsaved = self.loaded_track.as_ref().filter(|_| self.melody_unsaved());
        self.track_items.iter().filter_map(move |item| {
            let track = &item.track;
            let queued = matches!(
                track.analysis_status,
                TrackAnalysisStatus::Queued | TrackAnalysisStatus::Analysing
            );
            let can_redo =
                track.available && !queued && unsaved.is_none_or(|open| open.id != track.id);
            item.outdated.filter(|_| can_redo).map(|mode| (track, mode))
        })
    }

    /// Queues every track that an earlier version of the app analysed another way, behind
    /// everything else and all or none (Plan 20).
    pub fn reanalyse_outdated(&mut self) {
        let jobs: Vec<_> = self
            .outdated_tracks()
            .map(|(track, mode)| AnalysisJob {
                track_id: track.id.clone(),
                track_title: track.title.clone(),
                mode,
                priority: 0,
                state: AnalysisJobState::Pending,
            })
            .collect();
        let saved = self.db.in_transaction(|| {
            for job in &jobs {
                self.db
                    .set_track_analysis_status(&job.track_id, TrackAnalysisStatus::Queued)?;
                self.db.persist_queue_job(job)?;
            }
            Ok(())
        });
        if let Err(e) = saved {
            self.record_error("Failed to queue tracks to be analysed again", e);
            return;
        }
        let queued: HashSet<&str> = jobs.iter().map(|j| j.track_id.as_str()).collect();
        for item in &mut self.track_items {
            if queued.contains(item.track.id.as_str()) {
                item.track.analysis_status = TrackAnalysisStatus::Queued;
            }
        }
        for job in &jobs {
            self.analysis_queue
                .enqueue(&job.track_id, &job.track_title, job.mode, job.priority);
        }
        self.status_banner = Some(format!(
            "Queued {} to be analysed again.",
            counted(jobs.len(), "track")
        ));
    }

    pub fn set_queue_paused(&mut self, paused: bool) {
        self.analysis_queue.set_paused(paused);
    }

    pub fn prioritize_job(&mut self, track_id: &str) {
        if self.analysis_queue.prioritize(track_id)
            && let Some(job) = self
                .analysis_queue
                .jobs()
                .iter()
                .find(|j| j.track_id == track_id)
                .cloned()
            && let Err(e) = self.db.persist_queue_job(&job)
        {
            self.record_error("Failed to persist prioritized job", e);
        }
    }

    pub fn cancel_job(&mut self, track_id: &str) {
        if let Some(flag) = self.cancel_flags.get(track_id) {
            flag.store(true, Ordering::Release);
        }
        self.active_job_tokens.remove(track_id);
        self.analysis_queue.cancel(track_id);
        if let Err(e) = self.db.remove_queue_job(track_id) {
            self.record_error("Failed to remove cancelled queue job", e);
        }
        if let Err(e) = self.db.restore_track_analysis_status(track_id) {
            self.record_error("Failed to reset cancelled track status", e);
        }
        self.refresh_track(track_id);
    }

    /// Marks the job as failed. It can be retried, and is queued again after a restart.
    fn fail_analysis(&mut self, track_id: &str, error: String) {
        self.analysis_queue.mark_failed(track_id, error);
        if let Err(e) = self
            .db
            .set_track_analysis_status(track_id, TrackAnalysisStatus::Failed)
        {
            self.record_error("Failed to persist failed analysis status", e);
        }
        self.refresh_track(track_id);
    }

    /// Clears a finished job, once its result is stored.
    fn complete_analysis(&mut self, track_id: &str) {
        self.analysis_queue.mark_completed(track_id);
        if let Err(e) = self.db.remove_queue_job(track_id) {
            self.record_error("Failed to remove completed queue job", e);
        }
    }

    pub fn retry_job(&mut self, track_id: &str) {
        if self.analysis_queue.retry(track_id) {
            if let Err(e) = self.set_track_status(track_id, TrackAnalysisStatus::Queued) {
                self.record_error("Failed to update retried track status", e);
            }
            if let Some(job) = self
                .analysis_queue
                .jobs()
                .iter()
                .find(|j| j.track_id == track_id)
                .cloned()
                && let Err(e) = self.db.persist_queue_job(&job)
            {
                self.record_error("Failed to persist retried queue job", e);
            }
        }
    }

    pub fn pump_analysis_queue(&mut self) {
        self.analysis_queue
            .set_practicing(self.active_tab == ActiveTab::Practice && self.telemetry.playing);
        while let Some(job) = self.analysis_queue.claim_next_pending() {
            let track = match self.db.get_track(&job.track_id) {
                Ok(Some(t)) => t,
                Ok(None) => {
                    self.analysis_queue
                        .mark_failed(&job.track_id, "Track not found");
                    continue;
                }
                Err(e) => {
                    self.record_error("Failed to load track for analysis", e);
                    self.analysis_queue.retry(&job.track_id);
                    break;
                }
            };
            let job_id = self.next_job_id;
            self.next_job_id += 1;
            let flag = Arc::new(AtomicBool::new(false));
            let req = AnalysisRequest {
                job_id,
                track_id: track.id.clone(),
                source_path: PathBuf::from(&track.source_path),
                content_hash: track.content_hash.clone(),
                mode: job.mode,
                cancel_flag: Arc::clone(&flag),
            };
            match self.worker.submit_analysis(req) {
                Ok(()) => {
                    self.cancel_flags.insert(track.id.clone(), flag);
                    self.active_job_tokens.insert(track.id.clone(), job_id);
                    self.running_analyses.insert(job_id);
                    if let Err(e) = self.set_track_status(&track.id, TrackAnalysisStatus::Analysing)
                    {
                        self.record_error("Failed to update analysing status", e);
                    }
                    if let Err(e) = self.db.persist_queue_job(&job) {
                        self.record_error("Failed to persist running queue job", e);
                    }
                }
                Err(_) => {
                    // Bounded queue full: leave job pending for next poll cycle.
                    self.analysis_queue.retry(&track.id);
                    break;
                }
            }
        }
    }

    /// Submits files or folders to be scanned, hashed, and probed off the UI thread (Plan 3).
    pub fn handle_import_paths(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let req_id = self.next_io_request_id;
        self.next_io_request_id += 1;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let req = ImportRequest {
            request_id: req_id,
            paths: paths.to_vec(),
            cancel_flag: Arc::clone(&cancel_flag),
        };
        match self.worker.submit_import(req) {
            Ok(()) => {
                if self.running_imports.is_empty() {
                    self.import_failures.clear();
                }
                self.running_imports.push(RunningImport {
                    request_id: req_id,
                    cancel_flag,
                    mode: self.import_analysis_mode,
                    totals: ImportTotals::default(),
                });
                self.import_in_progress = true;
                self.show_import_banner("Scanning and probing audio files…".into());
            }
            Err(_) => {
                self.record_error(
                    "Import queue busy",
                    "Please wait for the current scan to finish and retry.",
                );
            }
        }
    }

    /// Whether an import is running that has not been told to stop.
    pub fn can_stop_import(&self) -> bool {
        self.running_imports.iter().any(|i| !i.is_stopping())
    }

    /// Stops every import, keeping the tracks already listed (Plan 18). Each one stays on
    /// the running list until the worker reports that it has ended.
    pub fn stop_imports(&mut self) {
        if !self.can_stop_import() {
            return;
        }
        for import in &self.running_imports {
            import.cancel_flag.store(true, Ordering::Release);
        }
        self.show_import_banner("Stopping the import…".into());
    }

    /// Saves a complete scan at once (used directly in deterministic tests).
    pub fn commit_import_batch(&mut self, batch: ScannedImportBatch) {
        self.import_failures.clear();
        let mut totals = ImportTotals::default();
        self.save_import_group(batch, self.import_analysis_mode, &mut totals);
        self.show_import_banner(totals.summary());
    }

    /// Saves some of an import's files, whole or not at all, queues the new tracks and
    /// updates only their rows: reading the whole library again is slow (Plan 16).
    fn save_import_group(
        &mut self,
        mut batch: ScannedImportBatch,
        mode: AnalysisInputMode,
        totals: &mut ImportTotals,
    ) {
        let mut failures = std::mem::take(&mut batch.failures);
        totals.ignored += batch.ignored_unsupported;
        let paths: Vec<PathBuf> = batch.probed.iter().map(|f| f.path.clone()).collect();
        let job_for = |track: &TrackRecord| AnalysisJob {
            track_id: track.id.clone(),
            track_title: track.title.clone(),
            mode,
            priority: 1,
            state: AnalysisJobState::Pending,
        };
        let saved = self.db.in_transaction(|| {
            let mut report = commit_scanned_batch(&self.db, batch)?;
            for track in &mut report.imported {
                track.analysis_status = TrackAnalysisStatus::Queued;
                self.db
                    .set_track_analysis_status(&track.id, track.analysis_status)?;
                self.db.persist_queue_job(&job_for(track))?;
            }
            Ok(report)
        });
        match saved {
            Ok(report) => {
                totals.imported += report.imported.len();
                totals.unchanged += report.skipped_unchanged;
                self.list_imported_tracks(report.imported, report.updated, mode);
            }
            Err(e) => {
                failures.extend(paths.into_iter().map(|path| ImportFailure {
                    path,
                    reason: format!("Could not be saved: {e}"),
                }));
                self.record_error("Import persistence error", e);
            }
        }
        totals.failed += failures.len();
        self.import_failures.extend(failures.iter().map(|fail| {
            let name = fail.path.file_name().and_then(|s| s.to_str());
            format!("{}: {}", name.unwrap_or("file"), fail.reason)
        }));
    }

    /// Queues and lists tracks just saved, and shows changes to those already listed.
    fn list_imported_tracks(
        &mut self,
        imported: Vec<TrackRecord>,
        updated: Vec<TrackRecord>,
        mode: AnalysisInputMode,
    ) {
        for track in updated {
            if let Some(item) = self.track_items.iter_mut().find(|i| i.track.id == track.id) {
                item.track = track;
            }
        }
        if imported.is_empty() {
            return;
        }
        for track in imported {
            self.analysis_queue
                .enqueue(&track.id, &track.title, mode, 1);
            self.track_items.push(TrackListItem {
                track,
                range_summary: None,
                fit_summary: None,
                outdated: None,
            });
        }
        // The order `list_tracks` uses.
        self.track_items
            .sort_by_cached_key(|i| i.track.title.to_ascii_lowercase());
    }

    fn show_import_banner(&mut self, text: String) {
        self.import_banner = Some(text.clone());
        self.status_banner = Some(text);
    }

    /// Takes an import off the running list; `None` if it was stopped by a deletion.
    fn end_import(&mut self, request_id: u64) -> Option<RunningImport> {
        let at = self
            .running_imports
            .iter()
            .position(|i| i.request_id == request_id)?;
        let import = self.running_imports.remove(at);
        self.import_in_progress = !self.running_imports.is_empty();
        Some(import)
    }

    /// Shows how an import ended. Imports stopped together are reported as one, by the
    /// last of them.
    fn report_import(&mut self, totals: ImportTotals, outcome: &str) {
        match self.running_imports.iter_mut().find(|i| i.is_stopping()) {
            Some(next) => next.totals.add(totals),
            None => self.show_import_banner(format!("{outcome}{}", totals.summary())),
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
                self.record_error("Rescan failed", e);
            }
        }
    }

    pub fn select_track(&mut self, track_id: String) {
        self.selected_track_id = Some(track_id.clone());
        self.prioritize_job(&track_id);
    }

    pub fn relink_track(&mut self, track_id: &str, new_path: &Path) {
        match self.db.relink_track(track_id, &new_path.to_string_lossy()) {
            Ok(true) => {
                self.status_banner = Some("Track file relinked cleanly.".into());
                self.refresh_track(track_id);
            }
            Ok(false) => {
                self.record_error("Relink failed", "Track record no longer exists.");
            }
            Err(e) => {
                self.record_error("Failed to relink track", e);
            }
        }
    }

    /// Asks before deleting a track's data, which cannot be undone (Plan 30).
    pub fn request_delete_track(&mut self, track_id: &str) {
        self.after_edits = Some(AfterEdits::DeleteTrack(track_id.into()));
    }

    pub fn delete_track_data(&mut self, track_id: &str) {
        // Cancel any running/queued analysis before deleting so late completions cannot resurrect it.
        if let Some(flag) = self.cancel_flags.remove(track_id) {
            flag.store(true, Ordering::Release);
        }
        self.active_job_tokens.remove(track_id);
        self.analysis_queue.cancel(track_id);
        if let Some((_, active_tid, flag)) = &self.active_decode_request
            && active_tid == track_id
        {
            flag.store(true, Ordering::Release);
            self.active_decode_request = None;
            self.loading_track_id = None;
        }
        match self.db.delete_track_data(track_id) {
            Ok(()) => {
                self.analysis_queue.remove(track_id);
                self.after_edits.take_if(
                    |next| matches!(next, AfterEdits::OpenTrack { track_id: id, .. } if id == track_id),
                );
                if self.selected_track_id.as_deref() == Some(track_id) {
                    self.selected_track_id = None;
                }
                if self.loaded_track.as_ref().is_some_and(|t| t.id == track_id) {
                    self.audio.send(AudioCommand::Pause);
                    self.loaded_track = None;
                    self.loaded_analysis_id = None;
                    self.loaded_revision = None;
                    self.melody_editor = None;
                    self.loaded_raw_contour.clear();
                    self.session_state = SessionState::Idle;
                }
                self.remove_orphaned_takes();
                self.refresh_track(track_id);
                if self
                    .reanalysis_review
                    .as_ref()
                    .is_some_and(|(id, _)| id == track_id)
                {
                    self.show_next_review();
                }
            }
            Err(e) => {
                self.record_error("Failed to delete track data", e);
            }
        }
    }

    pub fn set_track_comfort_rating(&mut self, track_id: &str, rating: Option<u8>) {
        if let Err(e) = self.db.set_track_comfort_rating(track_id, rating) {
            self.record_error("Failed to save comfort rating", e);
            return;
        }
        self.refresh_track(track_id);
    }

    /// Generates a built-in rights-cleared demo WAV vocal track so first-time
    /// users can immediately experience the full import -> analysis -> practice journey.
    pub fn create_and_import_demo_track(&mut self, target_dir: Option<&Path>) {
        let dir = target_dir
            .map(Path::to_path_buf)
            .or_else(|| self.demo_tracks_dir.clone())
            .unwrap_or_else(|| {
                dirs::data_local_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("rusty-voice")
                    .join("demo_tracks")
            });
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.record_error("Failed to create demo directory", e);
            return;
        }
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
            let pad_l = 0.08 * (2.0 * std::f64::consts::PI * 164.81 * t).sin();
            let pad_r = 0.08 * (2.0 * std::f64::consts::PI * 130.81 * t).sin();
            let l = ((vocal + pad_l).clamp(-0.98, 0.98) * f64::from(i16::MAX)) as i16;
            let r = ((vocal + pad_r).clamp(-0.98, 0.98) * f64::from(i16::MAX)) as i16;
            pcm_i16.push(l);
            pcm_i16.push(r);
        }

        match write_stereo_wav_i16(&path, sr, &pcm_i16) {
            Ok(()) => self.handle_import_paths(&[path]),
            Err(e) => self.record_error("Failed to write demo track", e),
        }
    }

    /// Requests asynchronous track decoding off the UI thread so practice opens
    /// responsively, cancelling any stale earlier open request (LIB-03, LIB-04, Plan 3).
    pub fn open_track_for_practice(&mut self, track_id: &str, seek_sec: Option<f64>) {
        self.open_track_for_practice_with_shift(track_id, seek_sec, None);
    }

    pub fn open_track_for_practice_with_shift(
        &mut self,
        track_id: &str,
        seek_sec: Option<f64>,
        override_shift: Option<i8>,
    ) {
        let track = match self.db.get_track(track_id) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(e) => {
                self.record_error("Failed to load track metadata", e);
                return;
            }
        };
        if !track.available {
            self.status_banner = Some("Track file is missing. Use Relink File first.".into());
            return;
        }
        self.prioritize_job(&track.id);

        self.after_edits = None;
        self.cancel_loading_take();
        // Cancel any previous in-flight decode request so a slower earlier selection
        // cannot overwrite the newer selection.
        if let Some((_, _, old_flag)) = self.active_decode_request.take() {
            old_flag.store(true, Ordering::Release);
        }

        let req_id = self.next_io_request_id;
        self.next_io_request_id += 1;
        let flag = Arc::new(AtomicBool::new(false));
        let req = DecodeRequest {
            request_id: req_id,
            track_id: track.id.clone(),
            source_path: PathBuf::from(&track.source_path),
            seek_sec,
            cancel_flag: Arc::clone(&flag),
        };
        match self.worker.submit_decode(req) {
            Ok(()) => {
                self.active_decode_request = Some((req_id, track.id.clone(), flag));
                self.pending_shift_after_decode = override_shift;
                self.loading_track_id = Some(track.id);
                self.session_state = SessionState::LoadingTrack;
                self.status_banner = Some(format!("Loading '{}'…", track.title));
            }
            Err(_) => {
                self.record_error(
                    "Decode queue busy",
                    "Please wait a moment and open the track again.",
                );
            }
        }
    }

    /// Opens a decoded track, or asks first if that would drop unsaved melody edits. Asking
    /// only now covers edits made while it loaded (Plan 23).
    fn open_decoded_track(
        &mut self,
        track_id: String,
        decoded: DecodedAudio,
        seek_sec: Option<f64>,
    ) {
        if !self.melody_unsaved() {
            self.finish_open_decoded_track(&track_id, decoded, seek_sec);
            return;
        }
        // Closing or deleting was asked for later than this track, so that question stays.
        if !self
            .after_edits
            .as_ref()
            .is_some_and(AfterEdits::needs_an_answer)
        {
            self.after_edits = Some(AfterEdits::OpenTrack {
                track_id,
                decoded,
                seek_sec,
            });
        }
        self.loading_track_id = None;
        self.status_banner = None;
        self.session_state = if self.telemetry.mode == PracticeMode::ListenOnly {
            SessionState::ListenOnly
        } else {
            SessionState::Paused
        };
    }

    /// Completes loading a decoded audio buffer into the practice session.
    fn finish_open_decoded_track(
        &mut self,
        track_id: &str,
        decoded: DecodedAudio,
        seek_sec: Option<f64>,
    ) {
        let track = match self.db.get_track(track_id) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(e) => {
                self.record_error("Failed to reload track after decode", e);
                return;
            }
        };

        let mut src = AudioSource::from_stereo(decoded.sample_rate_hz, decoded.stereo_interleaved);
        src.decoder_padding_frames = decoded.decoder_padding_frames;
        let mut has_stems = false;
        let mut raw_contour = Vec::new();
        let mut analysis_id = None;
        let mut auto_notes = None;

        match self.db.get_latest_analysis(&track.id) {
            Ok(Some(stored)) => {
                analysis_id = Some(stored.id.clone());
                raw_contour = stored.result.contour.clone();
                auto_notes = Some(stored.result.notes.clone());
                if let Some(stem_path) = stored.stem_cache_path.as_deref()
                    && let Ok(stems) = self
                        .stem_cache
                        .load_stems(Path::new(stem_path), &stored.result.separator_version)
                    && stems.vocal_mono.len() as i64 == src.total_frames()
                {
                    src.vocal_stem_mono = Some(stems.vocal_mono);
                    src.accompaniment_stereo = Some(stems.accompaniment_stereo);
                    has_stems = true;
                }
            }
            Ok(None) => {}
            Err(e) => self.record_error("Failed to read stored analysis", e),
        }

        let revision = match self.db.get_latest_melody_revision(&track.id) {
            Ok(r) => r,
            Err(e) => {
                self.record_error("Failed to read latest melody revision", e);
                None
            }
        };
        // Without its analysis the melody can still be corrected and saved (Plan 43).
        let analysis_id = analysis_id.or_else(|| revision.as_ref().map(|r| r.analysis_id.clone()));
        // Its notes may still be known (Plan 48).
        let auto_notes =
            auto_notes.or_else(|| self.db.get_analysis_notes(analysis_id.as_deref()?).ok());
        let editor = revision
            .as_ref()
            .map(|r| melody_editor(auto_notes, r, analysis_id.as_deref()));

        self.loaded_duration_sec = src.duration_sec();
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
        self.midi_parts.clear();
        self.piano_roll.selected_note_id = None;
        self.audition_vocal_only = false;
        self.active_loop = None;
        self.live_trace.clear();
        self.discard_pass();
        self.leakage_samples.clear();
        self.pass_faults.clear();
        self.last_score_summary = None;
        self.last_finalized_generation_id = None;
        self.playback_leakage_warning = false;
        self.loading_track_id = None;
        self.recheck_review();

        self.clear_history();
        self.load_history(&track.id);

        if let Some(shift) = self.pending_shift_after_decode.take() {
            self.telemetry.semitone_shift = shift;
            self.audio.send(AudioCommand::SetSemitoneShift(shift));
        } else if let Some(first) = self.saved_presets.first() {
            self.telemetry.semitone_shift = first.semitone_shift;
            self.audio
                .send(AudioCommand::SetSemitoneShift(first.semitone_shift));
            self.difficulty = first.difficulty;
        }

        self.active_tab = ActiveTab::Practice;
        self.session_state = if self.telemetry.mode == PracticeMode::ListenOnly {
            SessionState::ListenOnly
        } else {
            SessionState::Paused
        };
        self.status_banner = None;
        self.sync_mic_lifecycle();
    }

    /// Starts or stops microphone capture strictly according to AUD-02:
    /// active only in Audio Setup, Range Exercise, or Sing-Along/Reduced-Vocal practice.
    pub fn sync_mic_lifecycle(&mut self) {
        let should_capture = match self.active_tab {
            ActiveTab::Audio => true,
            ActiveTab::Profile => {
                self.range_exercise.as_ref().is_some_and(|e| e.active)
                    || self.warmup.as_ref().is_some_and(|w| w.active)
            }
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

    // --- Transport & Practice Commands ---

    /// Does nothing without a track: the engine still holds one that was deleted (Plan 34).
    pub fn play(&mut self) {
        if self.loaded_track.is_none() {
            return;
        }
        self.cancel_loading_take();
        self.audio.send(AudioCommand::Play);
    }

    pub fn pause(&mut self) {
        self.audio.send(AudioCommand::Pause);
        self.finalize_pass_score(true);
        if self.session_state != SessionState::Interrupted {
            self.session_state = if self.telemetry.mode == PracticeMode::ListenOnly {
                SessionState::ListenOnly
            } else {
                SessionState::Paused
            };
        }
    }

    pub fn toggle_play_pause(&mut self) {
        if self.telemetry.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Does nothing without a track, as with `play`.
    pub fn restart_phrase(&mut self) {
        if self.loaded_track.is_none() {
            return;
        }
        self.cancel_loading_take();
        self.audio.send(AudioCommand::RestartPhrase);
    }

    pub fn seek_seconds(&mut self, sec: f64) {
        self.audio.send(AudioCommand::SeekSeconds(sec.max(0.0)));
    }

    /// Sets a loop, which ends with the song at the latest: the song stops there, and would
    /// not go round. If that leaves less than a second, the last [`USUAL_LOOP_SEC`] are looped.
    pub fn set_loop_region(&mut self, mut region: Option<LoopRegion>) {
        if let Some(l) = region.as_mut()
            && l.end_sec() > self.loaded_duration_sec
        {
            let end = self.loaded_duration_sec;
            let start = if end - l.start_sec() < 1.0 {
                end - USUAL_LOOP_SEC
            } else {
                l.start_sec()
            };
            *l = LoopRegion::from_seconds(start, end, l.sample_rate_hz, l.enabled);
        }
        self.active_loop = region;
        self.audio.send(AudioCommand::SetLoopRegion(region));
    }

    /// The loop may start earlier than was asked for: see [`Self::set_loop_region`].
    fn seek_to_loop_start(&mut self) {
        if let Some(l) = self.active_loop {
            self.seek_seconds(l.start_sec());
        }
    }

    pub fn toggle_loop(&mut self) {
        if let Some(mut l) = self.active_loop {
            l.enabled = !l.enabled;
            self.set_loop_region(Some(l));
        } else if let Some(track) = &self.loaded_track {
            let start = self.telemetry.position_sec;
            let end = start + USUAL_LOOP_SEC;
            let l = LoopRegion::from_seconds(start, end, track.sample_rate_hz, true);
            self.set_loop_region(Some(l));
        }
    }

    pub fn set_count_in_enabled(&mut self, enabled: bool) {
        self.count_in_enabled = enabled;
        self.audio.send(AudioCommand::SetCountIn(enabled));
    }

    /// Requests a pitch-preserving playback speed, snapped to 5% steps within 50–100%.
    pub fn set_playback_speed(&mut self, speed: f64) {
        if !speed.is_finite() {
            return;
        }
        let snapped = ((speed * 20.0).round() / 20.0).clamp(MIN_PLAYBACK_SPEED, MAX_PLAYBACK_SPEED);
        self.playback_speed = snapped;
        self.audio.send(AudioCommand::SetPlaybackSpeed(snapped));
    }

    /// Turns progressive tempo on (starting at the ladder's first speed) or off
    /// (keeping the current speed).
    pub fn set_progressive_tempo(&mut self, enabled: bool) {
        self.progressive_tempo = enabled;
        if enabled {
            self.set_playback_speed(TempoLadder::default().start_speed);
            if self.telemetry.playing {
                self.restart_phrase();
            }
        }
    }

    /// Applies the tempo ladder to the pass just finalised. A step during playback
    /// restarts the phrase so the faster pass is scored from its start.
    fn advance_progressive_tempo(&mut self, finished: Option<&PhraseScoreSummary>, restart: bool) {
        let Some(summary) = finished.filter(|_| self.progressive_tempo) else {
            return;
        };
        let next = TempoLadder::default().next_speed(
            self.playback_speed,
            !summary.incomplete,
            summary.overall_score,
        );
        if (next - self.playback_speed).abs() > 1e-9 {
            self.set_playback_speed(next);
            if restart {
                self.restart_phrase();
            }
        }
    }

    /// Sets the practised octave (−1, 0, +1) relative to the written melody.
    /// Only targets move, so no key change is sent to the engine. A change
    /// discards the samples of the pass in progress, so a saved pass never mixes
    /// octaves, and moves the piano roll with the targets. A playing loop restarts
    /// at the new octave; without a loop playback carries on (Plan 11).
    pub fn set_octave_shift(&mut self, octave: i8) {
        let clamped = octave.clamp(MIN_OCTAVE_SHIFT, MAX_OCTAVE_SHIFT);
        let previous = self.octave_shift;
        if clamped == previous {
            return;
        }
        self.octave_shift = clamped;
        self.discard_pass();
        let moved_semitones = 12.0 * f64::from(clamped - previous);
        self.piano_roll.view_low_midi += moved_semitones;
        self.piano_roll.view_high_midi += moved_semitones;
        let looping = self.active_loop.is_some_and(|l| l.enabled);
        if self.telemetry.playing && looping && self.telemetry.mode != PracticeMode::ListenOnly {
            self.restart_phrase();
        }
    }

    /// Semitone shift of the singer's targets: key shift plus the practised octave.
    #[must_use]
    pub fn target_shift(&self) -> i8 {
        rusty_voice_scoring::target_shift(self.telemetry.semitone_shift, self.octave_shift)
    }

    /// Range fit of the active melody at the practised key and octave, when the
    /// active profile has a comfortable range.
    #[must_use]
    pub fn practice_range_fit(&self) -> Option<ShiftEvaluation> {
        let range = self.active_profile()?.comfortable_range?;
        let fit = evaluate_shift(self.active_notes(), range, self.target_shift());
        // With no scoreable target there is no fit to report, not a 0% fit.
        (fit.eligible_duration_sec > 0.0).then_some(fit)
    }

    pub fn set_semitone_shift(&mut self, shift: i8) {
        let clamped = shift.clamp(-6, 6);
        self.telemetry.semitone_shift = clamped;
        self.audio.send(AudioCommand::SetSemitoneShift(clamped));
    }

    pub fn set_practice_mode(&mut self, mode: PracticeMode) {
        if mode == PracticeMode::ReducedVocal && !self.loaded_has_stems {
            return;
        }
        self.telemetry.mode = mode;
        self.audio.send(AudioCommand::SetMode(mode));
        if mode == PracticeMode::ListenOnly {
            self.session_state = SessionState::ListenOnly;
        }
        self.sync_mic_lifecycle();
    }

    pub fn set_guide_vocal_level(&mut self, level: f32) {
        self.telemetry.guide_vocal_level = level;
        self.audio.send(AudioCommand::SetGuideVocalLevel(level));
    }

    pub fn set_master_volume(&mut self, vol: f32) {
        self.telemetry.master_volume = vol;
        self.audio.send(AudioCommand::SetMasterVolume(vol));
    }

    pub fn set_audition_vocal_only(&mut self, enabled: bool) {
        self.audition_vocal_only = enabled;
        self.audio.send(AudioCommand::SetAuditionVocalOnly(enabled));
    }

    pub fn trigger_reference_tone(&mut self, midi: f64, duration_sec: f64) {
        self.audio
            .send(AudioCommand::TriggerReferenceTone { midi, duration_sec });
    }

    pub fn retry_passage(&mut self, start_sec: f64, end_sec: f64) {
        let Some(track) = &self.loaded_track else {
            return;
        };
        let clamped_start = start_sec.max(0.0);
        let clamped_end = end_sec
            .min(self.telemetry.duration_sec.max(clamped_start + 2.0))
            .max(clamped_start + 0.5);
        let region =
            LoopRegion::from_seconds(clamped_start, clamped_end, track.sample_rate_hz, true);
        self.set_loop_region(Some(region));
        self.restart_phrase();
    }

    pub fn save_current_preset(&mut self) {
        let Some(track) = self.loaded_track.clone() else {
            return;
        };
        let preset = PracticePreset {
            id: self.clock.next_id(),
            profile_id: self.active_profile_id.clone(),
            track_id: track.id.clone(),
            name: if self.loop_preset_name.trim().is_empty() {
                "Saved Loop".into()
            } else {
                self.loop_preset_name.trim().to_string()
            },
            loop_start_frame: self.active_loop.map(|l| l.start_frame),
            loop_end_frame: self.active_loop.map(|l| l.end_frame),
            loop_sample_rate_hz: track.sample_rate_hz,
            loop_enabled: self.active_loop.is_some_and(|l| l.enabled),
            semitone_shift: self.telemetry.semitone_shift,
            guide_level: self.telemetry.guide_vocal_level,
            difficulty: self.difficulty,
            updated_at_utc: self.clock.now_utc_rfc3339(),
        };
        if let Err(e) = self.db.save_preset(&preset) {
            self.record_error("Failed to save practice preset", e);
            return;
        }
        match self.db.list_presets(&self.active_profile_id, &track.id) {
            Ok(read) => {
                (self.saved_presets, self.unreadable_presets) = read;
                self.status_banner = Some(format!("Saved preset '{}'.", preset.name));
            }
            Err(e) => self.record_error("Saved preset but failed to refresh preset list", e),
        }
    }

    pub fn apply_preset(&mut self, preset: &PracticePreset) {
        self.difficulty = preset.difficulty;
        self.set_semitone_shift(preset.semitone_shift);
        self.set_guide_vocal_level(preset.guide_level);
        if let (Some(a), Some(b)) = (preset.loop_start_frame, preset.loop_end_frame) {
            let l = LoopRegion {
                start_frame: a,
                end_frame: b,
                sample_rate_hz: preset.loop_sample_rate_hz,
                enabled: preset.loop_enabled,
            };
            self.set_loop_region(Some(l));
            self.seek_to_loop_start();
        }
    }

    /// Computes and optionally persists the score summary for the completed pass (SCO-01, HIS-01).
    ///
    /// Guarantees:
    /// - Listen-only mode never persists a scored attempt.
    /// - Each transport generation is finalized at most once.
    /// - Denied microphone produces an unscored summary and is never saved.
    /// - Persistence errors are surfaced via `last_error` without wiping existing `track_attempts`.
    ///
    /// Returns the summary produced by this call, or `None` when nothing was scored.
    pub fn finalize_pass_score(&mut self, persist: bool) -> Option<PhraseScoreSummary> {
        // Kept only if this pass is saved below.
        let take = self.pass_take.take();
        // Never score or persist in ListenOnly mode (PRA-02, Plan 1 & 2).
        if self.telemetry.mode == PracticeMode::ListenOnly {
            return None;
        }
        // Prevent duplicate finalization for the same transport generation.
        if self.last_finalized_generation_id == Some(self.current_generation_id) {
            return None;
        }
        let notes = self.active_notes().to_vec();
        if notes.is_empty() {
            return None;
        }

        let mut faults = self.pass_faults.clone();
        if matches!(self.telemetry.mic_status, MicStatus::Denied { .. })
            && !faults.contains(&AttemptFault::MicrophoneDenied)
        {
            faults.push(AttemptFault::MicrophoneDenied);
        }

        // If neither any valid samples nor any fault were captured in this generation,
        // avoid persisting spurious empty attempts on idle Pause clicks.
        if self.pass_samples.is_empty() && faults.is_empty() {
            return None;
        }

        let phrase_window_sec = self
            .active_loop
            .filter(|l| l.enabled)
            .map(|l| (l.start_sec(), l.end_sec()));

        let mut summary = score_phrase(
            &notes,
            &self.pass_samples,
            ScoringConfig {
                difficulty: self.difficulty,
                semitone_shift: self.target_shift(),
                phrase_window_sec,
            },
            &faults,
        );
        // Entry timing is reported beside the pitch score and never changes it (Plan 9).
        if !summary.unscored {
            summary.timing = score_onsets(
                &notes,
                &self.pass_samples,
                OnsetConfig {
                    difficulty: self.difficulty,
                    semitone_shift: self.target_shift(),
                    playback_speed: self.telemetry.playback_speed,
                    calibrated: self.telemetry.calibrated,
                    phrase_window_sec,
                },
            );
        }

        self.last_finalized_generation_id = Some(self.current_generation_id);

        let persist = persist && !summary.unscored && summary.eligible_sec > 0.25;
        if persist && self.melody_unsaved() {
            // An attempt names the revision it was sung against, and this melody has none (HIS-01).
            self.status_banner = Some(
                "This pass was not added to your history: the melody has unsaved changes. Save Revision first."
                    .into(),
            );
        } else if persist
            && let (Some(track), Some(rev)) = (&self.loaded_track, &self.loaded_revision)
        {
            let attempt = AttemptRecord {
                id: self.clock.next_id(),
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
                settings_snapshot: AttemptSettingsSnapshot {
                    practice_mode: self.telemetry.mode,
                    guide_vocal_level: self.telemetry.guide_vocal_level,
                    count_in_enabled: self.count_in_enabled,
                    scoring_tolerance_cents: self.difficulty.tolerance_cents(),
                    calibration_signature: self.telemetry.route_signature.clone(),
                    measured_offset_ms: self.telemetry.measured_offset_ms,
                    manual_offset_ms: self.telemetry.manual_offset_ms,
                    playback_speed: self.telemetry.playback_speed,
                    octave_shift: self.octave_shift,
                },
                created_at_utc: self.clock.now_utc_rfc3339(),
            };
            if let Err(e) = self.db.save_attempt(&attempt) {
                self.record_error("Failed to save practice attempt", e);
            } else {
                match self.db.list_attempts(&self.active_profile_id, &track.id) {
                    Ok(read) => (self.track_attempts, self.unreadable_attempts) = read,
                    Err(e) => self.record_error("Saved attempt but failed to reload history", e),
                }
                if let Some(take) = take {
                    self.save_take(attempt.id, take, !faults.is_empty());
                }
            }
        }

        self.last_score_summary = Some(summary.clone());
        Some(summary)
    }

    /// Returns only like-for-like comparable attempts matching the active profile,
    /// track, melody revision, phrase window, key shift, and difficulty (HIS-01, Plan 2).
    #[must_use]
    pub fn comparable_attempts(&self) -> Vec<&AttemptRecord> {
        let (Some(track), Some(rev)) = (&self.loaded_track, &self.loaded_revision) else {
            return Vec::new();
        };
        let phrase_window = self.phrase_window();
        self.track_attempts
            .iter()
            .filter(|a| {
                a.matches_context(
                    &self.active_profile_id,
                    &track.id,
                    &rev.id,
                    self.telemetry.semitone_shift,
                    self.octave_shift,
                    self.difficulty,
                    phrase_window,
                    self.telemetry.playback_speed,
                )
            })
            .collect()
    }

    /// The enabled loop window, which identifies the practised phrase (HIS-01).
    fn phrase_window(&self) -> Option<(f64, f64)> {
        self.active_loop
            .filter(|l| l.enabled)
            .map(|l| (l.start_sec(), l.end_sec()))
    }

    /// Pitch, timing and tempo progress for the phrase being practised (Plan 10).
    /// Pitch and timing trends use the like-for-like group; tempo reached uses the
    /// same phrase at any speed, so a ladder step does not hide earlier passes.
    #[must_use]
    pub fn phrase_progress(&self) -> PhraseProgress {
        // `track_attempts` is newest first; trends read oldest first.
        let comparable: Vec<&PhraseScoreSummary> = self
            .comparable_attempts()
            .into_iter()
            .rev()
            .map(|a| &a.summary)
            .collect();
        let any_speed: Vec<(f64, &PhraseScoreSummary)> =
            match (&self.loaded_track, &self.loaded_revision) {
                (Some(track), Some(rev)) => self
                    .track_attempts
                    .iter()
                    .filter(|a| {
                        a.matches_phrase_context(
                            &self.active_profile_id,
                            &track.id,
                            &rev.id,
                            self.telemetry.semitone_shift,
                            self.octave_shift,
                            self.difficulty,
                            self.phrase_window(),
                        )
                    })
                    .map(|a| (a.settings_snapshot.playback_speed, &a.summary))
                    .collect(),
                _ => Vec::new(),
            };
        PhraseProgress {
            pitch: pitch_trend(&comparable),
            timing: timing_trend(&comparable),
            tempo_reached: fastest_passing_speed(&any_speed, &TempoLadder::default()),
            any_attempts: !any_speed.is_empty(),
        }
    }

    /// Reopens a saved attempt's exact phrase window, key shift, difficulty, guide
    /// level, and reference melody revision (HIS-01, Plan 2 & 4). Asks first if that would
    /// drop unsaved melody edits (Plan 23).
    pub fn reopen_attempt(&mut self, attempt_id: &str) {
        if self.melody_unsaved() {
            self.after_edits = Some(AfterEdits::ReopenAttempt(attempt_id.into()));
        } else {
            self.restore_attempt(attempt_id);
        }
    }

    fn restore_attempt(&mut self, attempt_id: &str) {
        let att = match self.db.get_attempt(attempt_id) {
            Ok(Some(a)) => a,
            Ok(None) => return,
            Err(e) => {
                self.record_error("Failed to load saved attempt", e);
                return;
            }
        };
        let Some(track) = self.loaded_track.clone() else {
            return;
        };
        if att.track_id != track.id {
            return;
        }
        // Restore the exact melody revision used when this attempt was scored.
        match self.db.get_melody_revision_by_id(&att.melody_revision_id) {
            Ok(Some(rev)) => {
                let analysis_id = self.loaded_analysis_id.as_deref();
                let auto_notes = analysis_id.and_then(|id| self.db.get_analysis_notes(id).ok());
                self.melody_editor = Some(melody_editor(auto_notes, &rev, analysis_id));
                self.loaded_revision = Some(rev);
                self.piano_roll.selected_note_id = None;
            }
            Ok(None) => {}
            Err(e) => self.record_error("Failed to load attempt melody revision", e),
        }

        self.difficulty = att.difficulty;
        self.set_semitone_shift(att.semitone_shift);
        self.set_octave_shift(att.settings_snapshot.octave_shift);
        self.set_playback_speed(att.settings_snapshot.playback_speed);
        self.set_guide_vocal_level(att.settings_snapshot.guide_vocal_level);
        self.set_count_in_enabled(att.settings_snapshot.count_in_enabled);
        if let (Some(start), Some(end)) = (att.phrase_start_sec, att.phrase_end_sec) {
            let l = LoopRegion::from_seconds(start, end, track.sample_rate_hz, true);
            self.set_loop_region(Some(l));
            self.seek_to_loop_start();
        } else {
            self.set_loop_region(None);
            self.seek_seconds(0.0);
        }
        self.last_score_summary = Some(att.summary);
        self.status_banner =
            Some("Restored saved attempt phrase, settings, and melody revision.".into());
    }

    /// Asks before deleting a listed attempt, which cannot be undone (Plan 36).
    pub fn request_delete_attempt(&mut self, attempt_id: &str) {
        if let Some(name) = self.attempt_name(attempt_id) {
            let id = attempt_id.into();
            self.after_edits = Some(AfterEdits::DeleteAttempt { id, name });
        }
    }

    /// Asks before deleting a listed attempt's take, which cannot be undone (Plan 36).
    pub fn request_delete_take(&mut self, attempt_id: &str) {
        if let Some(name) = self.attempt_name(attempt_id) {
            let id = attempt_id.into();
            self.after_edits = Some(AfterEdits::DeleteTake { id, name });
        }
    }

    /// An attempt's number and score as the list shows them, or `None` when it is not listed.
    fn attempt_name(&self, attempt_id: &str) -> Option<String> {
        let listed = self.comparable_attempts();
        let index = listed.iter().position(|a| a.id == attempt_id)?;
        let score = listed[index]
            .summary
            .overall_score
            .map_or_else(|| "—".into(), |v| format!("{v:.0}/100"));
        Some(format!(
            "attempt #{} (Overall {score})",
            listed.len() - index
        ))
    }

    /// Deletes a single saved attempt summary without affecting other attempts (HIS-01, Plan 2 & 4).
    pub fn delete_attempt(&mut self, attempt_id: &str) {
        if let Err(e) = self.db.delete_attempt(attempt_id) {
            self.record_error("Failed to delete saved attempt", e);
            return;
        }
        self.remove_orphaned_takes();
        if let Some(track) = &self.loaded_track {
            match self.db.list_attempts(&self.active_profile_id, &track.id) {
                Ok(read) => (self.track_attempts, self.unreadable_attempts) = read,
                Err(e) => self.record_error("Deleted attempt but failed to reload history", e),
            }
        }
    }

    /// Asks before deleting the attempts left out of the list, if any were (Plan 41).
    pub fn request_delete_unreadable_attempts(&mut self) {
        if self.unreadable_attempts > 0 {
            let count = self.unreadable_attempts;
            self.after_edits = Some(AfterEdits::DeleteUnreadableAttempts(count));
        }
    }

    /// The same for presets.
    pub fn request_delete_unreadable_presets(&mut self) {
        if self.unreadable_presets > 0 {
            let count = self.unreadable_presets;
            self.after_edits = Some(AfterEdits::DeleteUnreadablePresets(count));
        }
    }

    fn delete_unreadable_attempts(&mut self) {
        let Some(track) = self.loaded_track.clone() else {
            return;
        };
        let singer = &self.active_profile_id;
        if let Err(e) = self.db.delete_unreadable_attempts(singer, &track.id) {
            self.record_error("Failed to delete unreadable attempts", e);
            return;
        }
        self.remove_orphaned_takes();
        self.load_history(&track.id);
    }

    fn delete_unreadable_presets(&mut self) {
        let Some(track) = self.loaded_track.clone() else {
            return;
        };
        let singer = &self.active_profile_id;
        if let Err(e) = self.db.delete_unreadable_presets(singer, &track.id) {
            self.record_error("Failed to delete unreadable presets", e);
            return;
        }
        self.load_history(&track.id);
    }

    // --- Take recording (Plan 14) ---

    /// Makes take recording available, keeping takes in `store`. Takes whose attempt is
    /// gone are removed, and the singer's saved choice is applied.
    pub fn use_take_store(&mut self, store: TakeStore) {
        self.take_store = Some(store);
        self.remove_orphaned_takes();
        if self.db.load_ui_preferences().is_ok_and(|p| p.record_takes) {
            self.record_takes = true;
            self.audio.send(AudioCommand::SetTakeRecording(true));
        }
    }

    /// Why takes cannot be recorded, or `None` when they can.
    #[must_use]
    pub const fn take_recording_unavailable_reason(&self) -> Option<&'static str> {
        if self.take_store.is_some() {
            None
        } else {
            Some("Takes cannot be recorded because local storage could not be opened.")
        }
    }

    /// Chooses whether each saved pass keeps its recording, and remembers the choice.
    /// Turning it off mid-pass discards what was held.
    pub fn set_record_takes(&mut self, on: bool) {
        if self.take_store.is_none() {
            return;
        }
        self.record_takes = on;
        self.pass_take = None;
        self.audio.send(AudioCommand::SetTakeRecording(on));
        self.save_ui_preferences();
    }

    /// Whether the attempt has a recording that is ready to play.
    #[must_use]
    pub fn has_take(&self, attempt_id: &str) -> bool {
        self.takes.contains(attempt_id)
    }

    /// Space used by all takes.
    #[must_use]
    pub const fn takes_bytes(&self) -> u64 {
        self.takes_bytes
    }

    /// Deletes an attempt's recording and keeps its score.
    pub fn delete_take(&mut self, attempt_id: &str) {
        let Some(store) = &self.take_store else {
            return;
        };
        if let Err(e) = store.delete(attempt_id) {
            self.record_error("Failed to delete the recording", e);
        }
        self.refresh_takes();
    }

    /// Plays an attempt's recording on its own, pausing the song.
    pub fn play_take(&mut self, attempt_id: &str) {
        let Some(path) = self.take_store.as_ref().and_then(|s| s.path(attempt_id)) else {
            return;
        };
        self.stop_take();
        if self.telemetry.playing {
            self.pause();
        }
        let request_id = self.next_io_request_id;
        self.next_io_request_id += 1;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let request = DecodeRequest {
            request_id,
            track_id: attempt_id.into(),
            source_path: path,
            seek_sec: None,
            cancel_flag: Arc::clone(&cancel_flag),
        };
        if self.worker.submit_decode(request).is_ok() {
            self.loading_take = Some((request_id, cancel_flag));
            self.last_played_take = Some(attempt_id.into());
        } else {
            self.record_error(
                "Failed to read the recording",
                "please try again in a moment",
            );
        }
    }

    /// Stops a take that is playing or still being read.
    pub fn stop_take(&mut self) {
        self.cancel_loading_take();
        self.last_played_take = None;
        self.audio.send(AudioCommand::StopTake);
    }

    fn cancel_loading_take(&mut self) {
        if let Some((_, cancel_flag)) = self.loading_take.take() {
            cancel_flag.store(true, Ordering::Release);
        }
    }

    /// Whether `request_id` was reading the take to play, which it then no longer is.
    fn finished_loading_take(&mut self, request_id: u64) -> bool {
        self.loading_take
            .take_if(|(id, _)| *id == request_id)
            .is_some()
    }

    /// Adds microphone audio to the current pass's take.
    fn collect_take(
        &mut self,
        generation_id: u64,
        sample_rate_hz: u32,
        start_frame: i64,
        samples: &[f32],
    ) {
        if !self.record_takes
            || generation_id != self.current_generation_id
            || self.last_finalized_generation_id == Some(generation_id)
        {
            return;
        }
        let take = self.pass_take.get_or_insert_with(|| PassTake {
            sample_rate_hz,
            next_frame: start_frame,
            samples: Vec::new(),
            has_gap: false,
        });
        take.has_gap |= take.next_frame != start_frame || take.sample_rate_hz != sample_rate_hz;
        take.next_frame = start_frame + samples.len() as i64;
        let room = (MAX_TAKE_SEC * sample_rate_hz as usize).saturating_sub(take.samples.len());
        take.samples.extend(
            samples
                .iter()
                .take(room)
                .map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16),
        );
    }

    /// Hands the recording of a saved attempt to the I/O worker.
    fn save_take(&mut self, attempt_id: String, take: PassTake, had_fault: bool) {
        let Some(store) = self.take_store.clone() else {
            return;
        };
        if take.has_gap || had_fault {
            self.status_banner = Some(TAKE_DROPPED.into());
            return;
        }
        let request = SaveTakeRequest {
            store,
            attempt_id: attempt_id.clone(),
            sample_rate_hz: take.sample_rate_hz,
            samples: take.samples,
        };
        match self.worker.submit_save_take(request) {
            Ok(()) => {
                self.saving_takes.insert(attempt_id);
            }
            Err(e) => self.record_error(TAKE_NOT_WRITTEN, format!("{e:?}")),
        }
    }

    fn finish_saving_take(&mut self, attempt_id: &str, error: Option<String>) {
        if let Some(e) = error {
            self.record_error(TAKE_NOT_WRITTEN, e);
        }
        // The attempt may have been deleted while its take was being written.
        if matches!(self.db.get_attempt(attempt_id), Ok(None)) {
            self.delete_take(attempt_id);
        } else {
            self.refresh_takes();
        }
        self.saving_takes.remove(attempt_id);
        self.finish_deletion();
    }

    /// Removes takes whose attempt is no longer in the library. Nothing is removed when
    /// the attempts cannot be read, because every take would then look orphaned.
    /// Returns whether no such take is left, as far as can be told.
    fn remove_orphaned_takes(&mut self) -> bool {
        let Some(store) = &self.take_store else {
            return false;
        };
        let removed = match self.db.attempt_ids() {
            Ok(ids) => store.retain(&ids).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        let all_removed = removed.is_ok();
        if let Err(e) = removed {
            self.record_error("Failed to delete recordings that are no longer needed", e);
        }
        self.refresh_takes();
        all_removed
    }

    fn refresh_takes(&mut self) {
        if let Some(store) = &self.take_store {
            self.takes = store.attempt_ids().unwrap_or_default();
            self.takes_bytes = store.total_bytes();
        }
        if self
            .last_played_take
            .as_ref()
            .is_some_and(|id| !self.takes.contains(id))
        {
            self.stop_take();
        }
    }

    /// Drops the current pass entirely when the singer changes, so no part of it, not even
    /// audio still on its way, counts for the next one (HIS-01, PRO-01).
    fn abandon_pass(&mut self) {
        self.discard_pass();
        self.last_finalized_generation_id = Some(self.current_generation_id);
    }

    /// Forgets what has been sung so far in this pass, because the melody or song it
    /// belongs to has changed.
    fn discard_pass(&mut self) {
        self.pass_samples.clear();
        self.pass_take = None;
    }

    /// Persists accessibility/display preferences across restarts (Plan 4).
    pub fn save_ui_preferences(&mut self) {
        let prefs = UiPreferences {
            reduced_motion: self.piano_roll.reduced_motion,
            high_contrast: self.piano_roll.high_contrast,
            label_scale: self.piano_roll.label_scale,
            record_takes: self.record_takes,
        };
        if let Err(e) = self.db.save_ui_preferences(&prefs) {
            self.record_error("Failed to persist accessibility preferences", e);
        }
    }

    pub fn save_current_melody_revision(&mut self) {
        let (Some(track), Some(analysis_id), Some(ed)) = (
            self.loaded_track.as_ref(),
            self.loaded_analysis_id.as_ref(),
            self.melody_editor.as_mut(),
        ) else {
            return;
        };
        // A target past the end of the song can never be sung.
        ed.trim_to(self.loaded_duration_sec);
        let parent_id = self.loaded_revision.as_ref().map(|r| r.id.clone());
        let new_rev = ed.commit_revision(analysis_id, parent_id, self.clock.now_utc_rfc3339());
        let track_id = track.id.clone();
        match self.db.save_melody_revision(&track_id, &new_rev) {
            Ok(()) => {
                self.loaded_revision = Some(new_rev);
                self.status_banner = Some(
                    "Melody revision saved. Song range & fit recalculated; earlier attempts keep their original reference revision."
                        .into(),
                );
                self.refresh_track(&track_id);
            }
            Err(e) => {
                self.record_error("Failed to save melody revision", e);
            }
        }
    }

    /// Why the melody cannot be reset, or `None` when it can (Plan 47).
    #[must_use]
    pub fn reset_unavailable_reason(&self) -> Option<&'static str> {
        self.melody_editor
            .as_ref()
            .is_some_and(|ed| !ed.can_reset())
            .then_some(
                "This melody cannot be reset, as its analysis could not be read. Analyse the \
                 track again to get automatic notes.",
            )
    }

    // --- MIDI melody import & export (Plan 13) ---

    /// Why the open track cannot import or export a melody, or `None` when it can.
    #[must_use]
    pub fn midi_unavailable_reason(&self) -> Option<&'static str> {
        self.melody_editor
            .is_none()
            .then_some("Analyse this track before importing or exporting its melody.")
    }

    /// Whether the melody on screen differs from the saved revision.
    #[must_use]
    pub fn melody_unsaved(&self) -> bool {
        self.melody_editor.as_ref().is_some_and(|ed| {
            self.loaded_revision
                .as_ref()
                .is_none_or(|rev| ed.notes() != rev.notes)
        })
    }

    /// Reads a MIDI file. A single part replaces the melody at once; several wait
    /// in `midi_parts` for [`Self::use_midi_part`].
    pub fn import_melody_midi(&mut self, path: &Path) {
        let parts = match self.midi_unavailable_reason() {
            Some(reason) => Err(reason.to_string()),
            None => read_midi_file(path),
        };
        match parts {
            Ok(parts) => {
                self.midi_parts = parts;
                if self.midi_parts.len() == 1 {
                    self.use_midi_part(0);
                }
            }
            Err(e) => self.record_error("MIDI import failed", e),
        }
    }

    /// Replaces the melody with one of the waiting parts, as an unsaved edit.
    pub fn use_midi_part(&mut self, index: usize) {
        let (Some(part), Some(track), Some(ed)) = (
            self.midi_parts.get(index),
            self.loaded_track.as_ref(),
            self.melody_editor.as_mut(),
        ) else {
            return;
        };
        ed.replace_notes(&part.notes, track.sample_rate_hz);
        let mut message = format!(
            "Imported {} from \"{}\".",
            counted(part.notes.len(), "note"),
            part.name
        );
        if part.chord_notes > 0 {
            message += &format!(
                " Left out {}.",
                counted(part.chord_notes, "lower chord note")
            );
        }
        if part.out_of_range > 0 {
            message += &format!(
                " Left out {} outside C1–C7 or too short to sing.",
                counted(part.out_of_range, "note")
            );
        }
        self.status_banner = Some(message + " Save Revision to keep them.");
        self.midi_parts.clear();
        self.piano_roll.selected_note_id = None;
        self.discard_pass();
    }

    /// Lines an imported melody up with the recording: its first note moves to the
    /// playhead and the rest keep their distance from it.
    pub fn start_melody_at_playhead(&mut self) {
        let playhead_sec = self.telemetry.position_sec;
        if self
            .melody_editor
            .as_mut()
            .is_some_and(|ed| ed.start_at(playhead_sec))
        {
            self.discard_pass();
        }
    }

    /// Warns about notes that saving will leave out, or `None` when all fit.
    #[must_use]
    pub fn melody_past_end_readout(&self) -> Option<String> {
        let count = self
            .melody_editor
            .as_ref()?
            .notes_past(self.loaded_duration_sec);
        let (are, them) = if count == 1 {
            ("is", "it")
        } else {
            ("are", "them")
        };
        (count > 0).then(|| {
            format!(
                "{} {are} past the end of the song. Save Revision leaves {them} out.",
                counted(count, "note")
            )
        })
    }

    /// Suggested export name: the track's title without characters that some file
    /// systems refuse.
    #[must_use]
    pub fn midi_export_file_name(&self) -> String {
        let title = self.loaded_track.as_ref().map_or("", |t| t.title.trim());
        let safe: String = title
            .chars()
            .map(|c| {
                if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
                    '-'
                } else {
                    c
                }
            })
            .collect();
        format!("{}.mid", if safe.is_empty() { "melody" } else { &safe })
    }

    /// Writes the melody on screen to a MIDI file, saved or not.
    pub fn export_melody_midi(&mut self, path: &Path) {
        let result = match (self.midi_unavailable_reason(), &self.loaded_track) {
            (None, Some(track)) => write_midi_file(path, self.active_notes(), &track.title),
            (reason, _) => Err(reason.unwrap_or("No track is open.").to_string()),
        };
        match result {
            Ok(count) => {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                self.status_banner =
                    Some(format!("Exported {} to {file}.", counted(count, "note")));
            }
            Err(e) => self.record_error("MIDI export failed", e),
        }
    }

    /// What the review window asks, or `None` when nothing waits for review or unsaved edits
    /// are asked about first.
    #[must_use]
    pub fn review_prompt(&self) -> Option<String> {
        if self.after_edits.is_some() {
            return None;
        }
        let (id, review) = self.reanalysis_review.as_ref()?;
        let item = self.track_items.iter().find(|i| i.track.id == *id);
        let track = item.map_or("This track".into(), |i| format!("\"{}\"", i.track.title));
        let (review, deletions_known) = match review {
            MelodyReview::Corrected {
                review,
                deletions_known,
            } => (review, *deletions_known),
            MelodyReview::Unreadable => {
                return Some(format!(
                    "The saved melody of {track} could not be read, so it cannot be merged. \
                     Replacing it stops using any corrections in it. Choose how to apply the \
                     new automatic analysis:"
                ));
            }
        };
        let edits = match review.existing_user_edited_count {
            0 if deletions_known => format!("{track} has deleted notes."),
            0 => format!("{track} may have deleted notes."),
            count => format!("{track} has {count} user-edited target(s)."),
        };
        let unknown = if deletions_known {
            ""
        } else {
            " An earlier version of it could not be read, so merging may bring back notes you \
             deleted."
        };
        let left_out = match review.left_out_count {
            0 => String::new(),
            count => format!(
                " Merging leaves out {} where you removed some.",
                counted(count, "new note")
            ),
        };
        Some(format!(
            "{edits}{unknown}{left_out} Choose how to apply the new automatic analysis:"
        ))
    }

    /// Whether the review can offer to merge: not if the saved melody cannot be read.
    #[must_use]
    pub fn review_can_merge(&self) -> bool {
        matches!(
            self.reanalysis_review,
            Some((_, MelodyReview::Corrected { .. }))
        )
    }

    /// What the window about unsaved edits asks, or `None` when nothing waits for an answer.
    #[must_use]
    pub fn unsaved_prompt(&self) -> Option<String> {
        let next = self.after_edits.as_ref()?;
        let open = self.loaded_track.as_ref()?;
        let action = match next {
            AfterEdits::OpenTrack { track_id, .. } if *track_id == open.id => {
                "opening it again".into()
            }
            AfterEdits::OpenTrack { track_id, .. } => {
                let item = self.track_items.iter().find(|i| i.track.id == *track_id);
                item.map_or("opening another track".into(), |i| {
                    format!("opening \"{}\"", i.track.title)
                })
            }
            AfterEdits::ReopenAttempt(_) => "reopening the attempt".into(),
            AfterEdits::Close => "closing the app".into(),
            AfterEdits::DeleteTrack(_)
            | AfterEdits::DeleteProfile(_)
            | AfterEdits::DeleteAttempt { .. }
            | AfterEdits::DeleteTake { .. }
            | AfterEdits::DeleteUnreadableAttempts(_)
            | AfterEdits::DeleteUnreadablePresets(_) => return None,
        };
        let left_out = self
            .melody_past_end_readout()
            .map_or(String::new(), |warning| format!(" {warning}"));
        Some(format!(
            "\"{}\" has melody edits that are not saved. Save them before {action}?{left_out}",
            open.title
        ))
    }

    /// What the window about deleting a track says, or `None` when that was not asked for.
    /// Saving edits is no answer to it, as the saved melody is deleted too.
    #[must_use]
    pub fn delete_prompt(&self) -> Option<String> {
        let Some(AfterEdits::DeleteTrack(id)) = &self.after_edits else {
            return None;
        };
        let item = self.track_items.iter().find(|i| i.track.id == *id);
        let track = item.map_or("this track".into(), |i| format!("\"{}\"", i.track.title));
        let open = self.loaded_track.as_ref().is_some_and(|t| t.id == *id);
        let edits = if open && self.melody_unsaved() {
            " Melody edits that are not saved go too."
        } else {
            ""
        };
        Some(format!(
            "Delete the data for {track}? This deletes its analysis and melody, and every \
             profile's attempts, recorded takes and presets for it.{edits} This cannot be \
             undone. The music file is kept."
        ))
    }

    /// What the window about deleting a profile says, or `None` when that was not asked for.
    #[must_use]
    pub fn delete_profile_prompt(&self) -> Option<String> {
        let Some(AfterEdits::DeleteProfile(id)) = &self.after_edits else {
            return None;
        };
        Some(format!(
            "Delete the profile \"{}\"? This deletes its vocal ranges, and its attempts, \
             recorded takes and presets for every track. This cannot be undone. Tracks and \
             their melodies are kept.",
            self.profiles.iter().find(|p| p.id == *id)?.name
        ))
    }

    /// What the window about deleting an attempt says, or `None` when that was not asked for.
    #[must_use]
    pub fn delete_attempt_prompt(&self) -> Option<String> {
        let Some(AfterEdits::DeleteAttempt { id, name }) = &self.after_edits else {
            return None;
        };
        let take = if self.has_take(id) || self.saving_takes.contains(id) {
            " and its recorded take"
        } else {
            ""
        };
        Some(format!(
            "Delete {name}? This deletes its score{take}. This cannot be undone."
        ))
    }

    /// What the window about deleting a take says, or `None` when that was not asked for.
    #[must_use]
    pub fn delete_take_prompt(&self) -> Option<String> {
        let Some(AfterEdits::DeleteTake { name, .. }) = &self.after_edits else {
            return None;
        };
        Some(format!(
            "Delete the recorded take of {name}? Its score is kept. This cannot be undone."
        ))
    }

    /// What the window about deleting attempts that cannot be read says, or `None` when that
    /// was not asked for.
    #[must_use]
    pub fn delete_unreadable_attempts_prompt(&self) -> Option<String> {
        let Some(AfterEdits::DeleteUnreadableAttempts(count)) = self.after_edits else {
            return None;
        };
        Some(format!(
            "Delete {} that could not be read for this track, with any recorded takes? This \
             cannot be undone. Attempts that can be read are kept.",
            counted(count, "saved attempt")
        ))
    }

    /// The same for presets.
    #[must_use]
    pub fn delete_unreadable_presets_prompt(&self) -> Option<String> {
        let Some(AfterEdits::DeleteUnreadablePresets(count)) = self.after_edits else {
            return None;
        };
        Some(format!(
            "Delete {} that could not be read for this track? This cannot be undone. Presets \
             that can be read are kept.",
            counted(count, "saved preset")
        ))
    }

    /// Saves the edits, then does what was asked for. If they cannot be saved, the question
    /// stays.
    pub fn save_edits_and_continue(&mut self) {
        self.save_current_melody_revision();
        if !self.melody_unsaved() {
            self.discard_edits_and_continue();
        }
    }

    /// Does what was asked for, which drops the melody on screen.
    pub fn discard_edits_and_continue(&mut self) {
        match self.after_edits.take() {
            Some(AfterEdits::OpenTrack {
                track_id,
                decoded,
                seek_sec,
            }) => self.finish_open_decoded_track(&track_id, decoded, seek_sec),
            Some(AfterEdits::ReopenAttempt(id)) => self.restore_attempt(&id),
            Some(AfterEdits::Close) => self.close_confirmed = true,
            Some(AfterEdits::DeleteTrack(id)) => self.delete_track_data(&id),
            Some(AfterEdits::DeleteProfile(id)) => self.delete_profile(&id),
            Some(AfterEdits::DeleteAttempt { id, .. }) => self.delete_attempt(&id),
            Some(AfterEdits::DeleteTake { id, .. }) => self.delete_take(&id),
            Some(AfterEdits::DeleteUnreadableAttempts(_)) => self.delete_unreadable_attempts(),
            Some(AfterEdits::DeleteUnreadablePresets(_)) => self.delete_unreadable_presets(),
            None => {}
        }
    }

    /// Whether closing would drop unsaved melody edits that the singer has not settled. The
    /// question names the open track: without one it could not be shown, and an app that
    /// refused anyway could never be closed.
    #[must_use]
    pub fn asks_before_closing(&self) -> bool {
        !self.close_confirmed && self.loaded_track.is_some() && self.melody_unsaved()
    }

    /// Whether the app may close now. If that would drop unsaved melody edits, it asks first
    /// instead (Plan 24).
    #[must_use]
    pub fn request_close(&mut self) -> bool {
        if !self.asks_before_closing() {
            return true;
        }
        self.after_edits = Some(AfterEdits::Close);
        false
    }

    /// Drops what was asked for, and leaves the melody as it is.
    pub fn keep_editing(&mut self) {
        self.after_edits = None;
    }

    /// The melody on screen as it would be saved, if it is this track's and has corrections
    /// not yet saved.
    fn unsaved_corrections(&self, track_id: &str) -> Option<MelodyRevision> {
        if self.loaded_track.as_ref()?.id != track_id || !self.melody_unsaved() {
            return None;
        }
        let ed = self.melody_editor.as_ref()?;
        let analysis_id = self.loaded_analysis_id.as_deref().unwrap_or_default();
        let parent_id = self.loaded_revision.as_ref().map(|r| r.id.clone());
        let melody = ed.commit_revision(analysis_id, parent_id, String::new());
        // Deleting a note that a merge kept can leave just what the analysis found. So does
        // a reset, but that is not a correction (Plan 45), and has nothing removed before it.
        let kept_note_deleted = || {
            let (removed_before, _) = self.db.removed_before(&melody);
            !removed_spans(&[], &removed_before, &melody.notes).is_empty()
        };
        (melody.user_modified || kept_note_deleted()).then_some(melody)
    }

    /// What to ask before these notes replace the track's melody, or `None` when it has no
    /// corrections, on screen or saved (ANA-04). A melody that cannot be read may have some
    /// (Plan 43).
    fn review_of(&self, track_id: &str, new_notes: &[NoteEvent]) -> Option<MelodyReview> {
        let melody = match self.unsaved_corrections(track_id) {
            Some(melody) => melody,
            None => match self.db.get_latest_melody_revision(track_id) {
                Ok(rev) => rev?,
                Err(_) => return Some(MelodyReview::Unreadable),
            },
        };
        // Then its analysis, which can be long, need not be read.
        if !melody.user_modified && self.db.removed_before(&melody) == (Vec::new(), true) {
            return None;
        }
        let (review, deletions_known) = self.db.review_melody(&melody, new_notes.to_vec());
        // What was deleted may be all there is to ask about (Plan 44).
        (review.requires_user_confirmation || !deletions_known).then_some(MelodyReview::Corrected {
            review,
            deletions_known,
        })
    }

    /// Asks about the next analysis waiting for the singer to choose between it and their
    /// corrections (ANA-04). One whose corrections are gone by now is used unasked, as if
    /// it had just finished.
    fn show_next_review(&mut self) {
        self.reanalysis_review = None;
        for id in self.db.tracks_waiting_for_review().unwrap_or_default() {
            let Ok(Some(pending)) = self.db.get_pending_reanalysis(&id) else {
                continue;
            };
            match self.review_of(&id, &pending.result.notes) {
                Some(review) => {
                    self.reanalysis_review = Some((id, review));
                    return;
                }
                None => {
                    self.publish_reanalysis(&id, ReanalysisPublishMode::ReplaceAllWithAutomatic);
                }
            }
        }
    }

    /// Moves on from the review on screen if opening a track discarded the unsaved
    /// corrections it was about.
    fn recheck_review(&mut self) {
        // Whether to ask does not depend on the new notes.
        let settled = self
            .reanalysis_review
            .as_ref()
            .is_some_and(|(id, _)| self.review_of(id, &[]).is_none());
        if settled {
            self.show_next_review();
        }
    }

    pub fn accept_reanalysis_merge(&mut self) {
        self.publish_active_reanalysis(ReanalysisPublishMode::MergePreservingUserEdits);
    }

    pub fn accept_reanalysis_replace(&mut self) {
        self.publish_active_reanalysis(ReanalysisPublishMode::ReplaceAllWithAutomatic);
    }

    fn publish_active_reanalysis(&mut self, mode: ReanalysisPublishMode) {
        let Some((tid, _review)) = self.reanalysis_review.clone() else {
            return;
        };
        // The saved melody is what gets merged, so corrections on screen are saved first.
        if mode == ReanalysisPublishMode::MergePreservingUserEdits
            && self.unsaved_corrections(&tid).is_some()
        {
            self.save_current_melody_revision();
            if self.melody_unsaved() {
                return;
            }
        }
        if self.publish_reanalysis(&tid, mode) {
            self.show_next_review();
        }
    }

    /// Puts a waiting analysis into use. Returns whether it is no longer waiting.
    fn publish_reanalysis(&mut self, tid: &str, mode: ReanalysisPublishMode) -> bool {
        let now = self.clock.now_utc_rfc3339();
        match self.db.publish_pending_reanalysis(tid, mode, &now) {
            Ok(Some((stored, rev))) => {
                if self.loaded_track.as_ref().is_some_and(|t| t.id == tid) {
                    self.loaded_analysis_id = Some(stored.id);
                    self.loaded_raw_contour = stored.result.contour;
                    self.melody_editor =
                        Some(MelodyEditor::new(stored.result.notes, rev.notes.clone()));
                    self.loaded_revision = Some(rev);
                    self.loaded_has_stems = stored.stem_cache_path.is_some();
                    self.piano_roll.selected_note_id = None;
                    self.discard_pass();
                }
                self.refresh_track(tid);
                true
            }
            Ok(None) => {
                self.record_error(
                    "Reanalysis publication failed",
                    "Pending reanalysis record was not found.",
                );
                true
            }
            Err(e) => {
                self.record_error("Failed to publish reanalysis atomically", e);
                false
            }
        }
    }

    pub fn cancel_reanalysis_review(&mut self) {
        let Some((tid, _)) = self.reanalysis_review.take() else {
            return;
        };
        match self.db.delete_pending_reanalysis(&tid) {
            Ok(()) => {
                self.show_next_review();
                self.refresh_track(&tid);
            }
            Err(e) => self.record_error("Failed to discard pending reanalysis", e),
        }
    }

    // --- Profile & Guided Range Exercise Commands (PRO-01, PRO-02) ---

    pub fn switch_profile(&mut self, profile_id: String) {
        if self.profiles.iter().any(|p| p.id == profile_id) {
            if self.active_profile_id != profile_id {
                self.abandon_pass();
                self.last_score_summary = None;
                // The attempt waiting to be reopened is the last singer's (Plan 33).
                self.after_edits
                    .take_if(|next| matches!(next, AfterEdits::ReopenAttempt(_)));
                self.clear_history();
                self.stop_singers_activity();
            }
            self.active_profile_id = profile_id;
            self.sync_manual_range_fields();
            self.refresh_library();
            if let Some(track) = self.loaded_track.clone() {
                self.load_history(&track.id);
            }
        }
    }

    /// Stops what the last singer left running or on screen, so that the next one does not
    /// go on with it (Plan 38).
    fn stop_singers_activity(&mut self) {
        self.stop_take();
        self.live_trace.clear();
        // Dropped rather than stopped: what was found or matched is the last singer's.
        self.range_exercise = None;
        self.warmup = None;
        self.sync_mic_lifecycle();
        // A singer with a saved range gets that instead.
        self.manual_low_text = DEFAULT_LOW_NOTE.into();
        self.manual_high_text = DEFAULT_HIGH_NOTE.into();
    }

    /// Reads the active singer's presets and attempts for a track. What cannot be read stays
    /// as it was, so clear it first if it may be another singer's or track's (Plan 35).
    fn load_history(&mut self, track_id: &str) {
        match self.db.list_presets(&self.active_profile_id, track_id) {
            Ok(read) => (self.saved_presets, self.unreadable_presets) = read,
            Err(e) => self.record_error("Failed to load saved presets", e),
        }
        match self.db.list_attempts(&self.active_profile_id, track_id) {
            Ok(read) => (self.track_attempts, self.unreadable_attempts) = read,
            Err(e) => self.record_error("Failed to load attempt history", e),
        }
    }

    /// Says that attempts are missing from the list, if any are (Plan 37).
    #[must_use]
    pub fn unreadable_attempts_readout(&self) -> Option<String> {
        unreadable_readout(self.unreadable_attempts, "saved attempt")
    }

    /// The same for presets.
    #[must_use]
    pub fn unreadable_presets_readout(&self) -> Option<String> {
        unreadable_readout(self.unreadable_presets, "saved preset")
    }

    /// Forgets the attempts and presets shown, and any question about deleting one of them.
    fn clear_history(&mut self) {
        self.track_attempts.clear();
        self.saved_presets.clear();
        self.unreadable_attempts = 0;
        self.unreadable_presets = 0;
        self.after_edits.take_if(|next| {
            matches!(
                next,
                AfterEdits::DeleteAttempt { .. }
                    | AfterEdits::DeleteTake { .. }
                    | AfterEdits::DeleteUnreadableAttempts(_)
                    | AfterEdits::DeleteUnreadablePresets(_)
            )
        });
    }

    pub fn add_profile(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let p = SingerProfile::new(self.clock.next_id(), trimmed);
        if let Err(e) = self.db.upsert_profile(&p) {
            self.record_error("Failed to create singer profile", e);
            return;
        }
        let id = p.id.clone();
        self.profiles.push(p);
        self.new_profile_name.clear();
        self.switch_profile(id);
    }

    /// Asks before deleting the active profile, which cannot be undone (Plan 31). Another
    /// may be active by the time of the answer, so the question keeps to this one.
    pub fn request_delete_profile(&mut self) {
        self.after_edits = Some(AfterEdits::DeleteProfile(self.active_profile_id.clone()));
    }

    fn delete_profile(&mut self, del_id: &str) {
        if self.profiles.len() <= 1 {
            return;
        }
        if let Err(e) = self.db.delete_profile_data(del_id) {
            self.record_error("Failed to delete singer profile", e);
            return;
        }
        self.remove_orphaned_takes();
        self.profiles.retain(|p| p.id != del_id);
        if self.active_profile_id == del_id {
            self.switch_profile(self.profiles[0].id.clone());
        }
    }

    pub fn save_manual_range(&mut self) {
        let Some(range) = parse_manual_range(&self.manual_low_text, &self.manual_high_text) else {
            self.status_banner =
                Some("Invalid note range. Enter notes like A2 and C4 with low <= high.".into());
            return;
        };
        let now = self.clock.now_utc_rfc3339();
        let Some(mut updated) = self.active_profile().cloned() else {
            return;
        };
        updated.set_comfortable_range(range, Some(now));
        if let Err(e) = self.db.upsert_profile(&updated) {
            self.record_error("Failed to save comfortable vocal range", e);
            return;
        }
        if let Some(prof) = self.active_profile_mut() {
            *prof = updated;
        }
        self.status_banner = Some(format!(
            "Saved comfortable range {}. Library fit rankings updated.",
            range.label()
        ));
        self.refresh_library();
    }

    pub fn clear_comfortable_range(&mut self) {
        let Some(mut updated) = self.active_profile().cloned() else {
            return;
        };
        updated.comfortable_range = None;
        if let Err(e) = self.db.upsert_profile(&updated) {
            self.record_error("Failed to clear comfortable range", e);
            return;
        }
        if let Some(prof) = self.active_profile_mut() {
            *prof = updated;
        }
        self.refresh_library();
    }

    pub fn start_range_exercise(&mut self) {
        let start_midi = parse_note_name(&self.range_exercise_start_text).unwrap_or(55.0);
        if let Some(w) = self.warmup.as_mut() {
            w.stop();
        }
        self.range_exercise = Some(RangeExerciseState::start(start_midi));
        self.sync_mic_lifecycle();
        self.trigger_reference_tone(start_midi, 1.0);
    }

    pub fn replay_range_reference(&mut self) {
        if let Some(midi) = self.range_exercise.as_ref().map(|e| e.current_target_midi) {
            self.trigger_reference_tone(midi, 1.0);
        }
    }

    pub fn skip_or_switch_range_exercise(&mut self) {
        let mut next_tone = None;
        let mut should_sync = false;
        if let Some(ex) = self.range_exercise.as_mut() {
            ex.skip_or_switch_direction();
            if ex.active {
                next_tone = Some(ex.current_target_midi);
            } else {
                should_sync = true;
            }
        }
        if let Some(midi) = next_tone {
            self.trigger_reference_tone(midi, 1.0);
        }
        if should_sync {
            self.sync_mic_lifecycle();
        }
    }

    pub fn stop_range_exercise(&mut self) {
        if let Some(ex) = self.range_exercise.as_mut() {
            ex.stop();
        }
        self.sync_mic_lifecycle();
    }

    pub fn confirm_suggested_range(&mut self) {
        let Some(sug) = self.range_exercise.as_ref().and_then(|e| e.suggested_range) else {
            return;
        };
        let now = self.clock.now_utc_rfc3339();
        let Some(mut updated) = self.active_profile().cloned() else {
            return;
        };
        updated.set_comfortable_range(sug, Some(now));
        if let Err(e) = self.db.upsert_profile(&updated) {
            self.record_error("Failed to save confirmed vocal range", e);
            return;
        }
        if let Some(prof) = self.active_profile_mut() {
            *prof = updated;
        }
        if let Some(ex) = self.range_exercise.as_mut() {
            ex.stop();
        }
        self.sync_manual_range_fields();
        self.refresh_library();
        self.sync_mic_lifecycle();
    }

    // --- Range warm-ups (Plan 12) ---

    /// Why the active profile cannot start a warm-up, or `None` when it can.
    pub fn warmup_unavailable_reason(&self) -> Option<String> {
        rusty_voice_scoring::warmup_unavailable_reason(
            self.active_profile().and_then(|p| p.comfortable_range),
        )
    }

    /// Starts a warm-up from the active profile's comfortable range, stopping any
    /// range exercise, and plays the first root.
    pub fn start_warmup(&mut self) {
        let Some(range) = self.active_profile().and_then(|p| p.comfortable_range) else {
            return;
        };
        let Some(warmup) = WarmupState::start(range) else {
            return;
        };
        if let Some(ex) = self.range_exercise.as_mut() {
            ex.stop();
        }
        let root = warmup.current_step().map(|s| s.target_midi);
        self.warmup = Some(warmup);
        self.sync_mic_lifecycle();
        if let Some(midi) = root {
            self.trigger_reference_tone(midi, 1.0);
        }
    }

    pub fn replay_warmup_note(&mut self) {
        if let Some(midi) = self.warmup_target_midi() {
            self.trigger_reference_tone(midi, 1.0);
        }
    }

    pub fn skip_warmup_note(&mut self) {
        let event = self.warmup.as_mut().and_then(WarmupState::skip);
        self.after_warmup_event(event);
    }

    pub fn stop_warmup(&mut self) {
        if let Some(w) = self.warmup.as_mut() {
            w.stop();
        }
        self.sync_mic_lifecycle();
    }

    fn warmup_target_midi(&self) -> Option<f64> {
        self.warmup
            .as_ref()
            .and_then(WarmupState::current_step)
            .map(|s| s.target_midi)
    }

    /// Plays the root when a new repetition begins; releases the microphone once finished.
    fn after_warmup_event(&mut self, event: Option<WarmupEvent>) {
        match event {
            Some(WarmupEvent::NoteMatched) => {
                if self
                    .warmup
                    .as_ref()
                    .is_some_and(WarmupState::starts_repetition)
                    && let Some(midi) = self.warmup_target_midi()
                {
                    self.trigger_reference_tone(midi, 0.75);
                }
            }
            Some(WarmupEvent::Finished) => self.sync_mic_lifecycle(),
            None => {}
        }
    }

    // --- Audio & Privacy Commands ---

    pub fn refresh_devices(&mut self) {
        self.devices = self.audio.list_devices();
    }

    pub fn select_output_device(&mut self, device_id: Option<String>) {
        self.selected_output_id = device_id.clone();
        self.audio
            .send(AudioCommand::SelectOutputDevice { device_id });
    }

    pub fn select_input_device(&mut self, device_id: Option<String>, channel: u16) {
        self.selected_input_id = device_id.clone();
        self.selected_input_channel = channel;
        self.audio
            .send(AudioCommand::SelectInputDevice { device_id, channel });
    }

    pub fn trigger_test_tone(&mut self) {
        self.audio.send(AudioCommand::TriggerTestTone);
    }

    pub fn retry_mic_access(&mut self) {
        self.audio.send(AudioCommand::StartMicCapture);
    }

    pub fn start_loopback_calibration(&mut self) {
        self.calibration_status_msg = Some(
            "Playing calibration chirp… hold headphone earpiece near mic (or use loopback).".into(),
        );
        self.audio.send(AudioCommand::StartLoopbackCalibration);
    }

    pub fn set_manual_offset_ms(&mut self, ms: f64) {
        self.manual_offset_ms_ui = ms;
        self.audio.send(AudioCommand::SetManualOffsetMs(ms));
        if let Some(sig) = self.telemetry.route_signature.clone() {
            let rec = CalibrationRecord {
                signature: sig,
                measured_offset_sec: self.telemetry.measured_offset_ms / 1_000.0,
                manual_offset_sec: ms / 1_000.0,
                calibrated_at_utc: self.clock.now_utc_rfc3339(),
            };
            if let Err(e) = self.db.save_calibration(&rec) {
                self.record_error("Failed to save manual calibration offset", e);
            }
        }
    }

    pub fn set_monitoring(&mut self, enabled: bool, gain: f32) {
        self.monitoring_enabled_ui = enabled;
        self.monitoring_gain_ui = gain;
        self.audio
            .send(AudioCommand::SetMonitoring { enabled, gain });
    }

    pub fn simulate_device_loss(&mut self, reason: impl Into<String>) {
        self.audio
            .send(AudioCommand::SimulateDeviceLoss(reason.into()));
    }

    pub fn set_cache_budget_mb(&mut self, mb: u64) {
        self.cache_budget_mb = mb;
        let bytes = mb * 1024 * 1024;
        self.stem_cache.set_budget_bytes(bytes);
        self.worker.update_cache_budget(bytes);
        if let Err(e) = self.stem_cache.enforce_budget() {
            self.record_error("Failed to enforce stem cache budget", e);
        }
    }

    pub fn clear_stem_cache(&mut self) {
        match self.stem_cache.clear() {
            Ok(removed) => {
                self.status_banner = Some(format!(
                    "Cleared {removed} cached stem file(s). Melody edits and practice history preserved."
                ));
            }
            Err(e) => self.record_error("Failed to clear stem cache", e),
        }
    }

    pub fn export_redacted_diagnostics(&mut self) {
        match self.db.export_redacted_diagnostics() {
            Ok(json) => self.last_diagnostic_preview = Some(json),
            Err(e) => self.record_error("Failed to export redacted diagnostics", e),
        }
    }

    pub fn delete_all_local_data(&mut self) {
        if let Err(e) = self.db.delete_all_data() {
            self.record_error("Failed to delete local database records", e);
            return;
        }
        self.cancel_all_background_work();
        self.remove_orphaned_takes();
        self.record_takes = false;
        self.pass_take = None;
        self.audio.send(AudioCommand::SetTakeRecording(false));
        self.save_ui_preferences();
        let mut problems = String::new();
        if let Err(e) = self.stem_cache.clear() {
            self.record_error("Deleted DB records but failed to clear stem cache", e);
            problems += STEMS_LEFT;
        }
        self.confirm_delete_all = false;
        self.after_edits = None;
        self.reanalysis_review = None;
        self.audio.send(AudioCommand::Pause);
        self.loaded_track = None;
        self.loaded_analysis_id = None;
        self.loaded_revision = None;
        self.melody_editor = None;
        self.loaded_raw_contour.clear();
        self.session_state = SessionState::Idle;
        self.start_with_a_new_singer();
        self.unfinished_deletion = Some(problems);
        self.status_banner =
            Some("Library data deleted. Work still being finished will be deleted next.".into());
        self.finish_deletion();
    }

    /// Replaces the singers, who have just been deleted, by an empty one as on first start.
    /// Attempts and presets cannot be saved for a singer who is not stored (Plan 39).
    fn start_with_a_new_singer(&mut self) {
        let singer = SingerProfile::new(self.clock.next_id(), DEFAULT_SINGER);
        if let Err(e) = self.db.upsert_profile(&singer) {
            self.record_error("Failed to persist default singer profile", e);
        }
        let id = singer.id.clone();
        self.profiles = vec![singer];
        self.switch_profile(id);
    }

    /// Cancels imports, analyses and loading, so nothing they produce outlives the library.
    fn cancel_all_background_work(&mut self) {
        for (_, flag) in self.cancel_flags.drain() {
            flag.store(true, Ordering::Release);
        }
        self.active_job_tokens.clear();
        self.deleted_analyses = self.running_analyses.clone();
        self.analysis_queue.clear();
        for import in self.running_imports.drain(..) {
            import.cancel_flag.store(true, Ordering::Release);
        }
        self.import_in_progress = false;
        if let Some((_, _, flag)) = self.active_decode_request.take() {
            flag.store(true, Ordering::Release);
        }
        self.loading_track_id = None;
        self.stop_take();
    }

    /// Notes that the worker has finished with an analysis. One that was running when
    /// everything was deleted may still have stored its stems, which go too.
    fn finish_analysis_job(&mut self, job_id: u64, stem_cache_path: Option<&str>) {
        self.running_analyses.remove(&job_id);
        if !self.deleted_analyses.remove(&job_id) {
            return;
        }
        if let Some(path) = stem_cache_path
            && let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            self.record_error("Failed to delete separated vocals", e);
            if let Some(problems) = &mut self.unfinished_deletion {
                *problems += STEMS_LEFT;
            }
        }
        self.finish_deletion();
    }

    /// Reports how deleting everything went, once nothing that was running can add to it.
    fn finish_deletion(&mut self) {
        if !self.saving_takes.is_empty() || !self.deleted_analyses.is_empty() {
            return;
        }
        let Some(mut problems) = self.unfinished_deletion.take() else {
            return;
        };
        if !self.remove_orphaned_takes() {
            problems += TAKES_LEFT;
        }
        self.status_banner = Some(if problems.is_empty() {
            ALL_DELETED.into()
        } else {
            format!("Library data deleted.{problems}")
        });
    }

    /// Polls background worker events and real-time audio events (deterministic step).
    pub fn poll_background_events(&mut self) {
        // 1. Poll background worker events (analysis + import + decode).
        for ev in self.worker.poll_events() {
            match ev {
                WorkerEvent::AnalysisProgress {
                    job_id,
                    track_id,
                    progress,
                } => {
                    if self.active_job_tokens.get(&track_id) != Some(&job_id) {
                        continue;
                    }
                    self.analysis_queue.update_progress(&track_id, progress);
                }
                WorkerEvent::AnalysisCompleted {
                    job_id,
                    track_id,
                    result,
                    stem_cache_path,
                } => {
                    self.finish_analysis_job(job_id, stem_cache_path.as_deref());
                    // Reject late completions from cancelled, replaced, or deleted jobs (Plan 3).
                    if self.active_job_tokens.get(&track_id) != Some(&job_id) {
                        continue;
                    }
                    self.active_job_tokens.remove(&track_id);
                    self.cancel_flags.remove(&track_id);

                    // Ensure track was not deleted while analysis was in flight.
                    match self.db.get_track(&track_id) {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            self.analysis_queue.cancel(&track_id);
                            continue;
                        }
                        Err(e) => {
                            self.fail_analysis(&track_id, e.to_string());
                            self.record_error("Failed to verify track before saving analysis", e);
                            continue;
                        }
                    }

                    let result = *result;
                    // Check if user corrections, saved or not, require review before replacing
                    // (ANA-04, Plans 3 and 21).
                    if let Some(review) = self.review_of(&track_id, &result.notes) {
                        // Persist pending reanalysis durably so restart preserves contour/stems/metadata!
                        let now = self.clock.now_utc_rfc3339();
                        if let Err(e) = self.db.save_pending_reanalysis(
                            &track_id,
                            &result,
                            stem_cache_path.as_deref(),
                            &now,
                        ) {
                            self.fail_analysis(&track_id, e.to_string());
                            self.record_error("Failed to save pending reanalysis for review", e);
                        } else {
                            self.complete_analysis(&track_id);
                            // The corrected melody stays in use until the singer decides.
                            if let Err(e) = self.db.restore_track_analysis_status(&track_id) {
                                self.record_error("Failed to restore track status", e);
                            }
                            // One already on screen is answered first.
                            if self
                                .reanalysis_review
                                .as_ref()
                                .is_none_or(|(id, _)| *id == track_id)
                            {
                                self.reanalysis_review = Some((track_id.clone(), review));
                            }
                            self.status_banner = Some(
                                "Reanalysis finished for an edited track — review before replacing your corrected targets."
                                    .into(),
                            );
                        }
                        self.refresh_track(&track_id);
                        continue;
                    }

                    match self
                        .db
                        .save_analysis(&track_id, &result, stem_cache_path.as_deref())
                    {
                        Ok((stored, rev)) => {
                            self.complete_analysis(&track_id);
                            if self.loaded_track.as_ref().is_some_and(|t| t.id == track_id) {
                                self.loaded_analysis_id = Some(stored.id);
                                self.loaded_raw_contour = result.contour;
                                self.melody_editor =
                                    Some(MelodyEditor::new(result.notes, rev.notes.clone()));
                                self.loaded_revision = Some(rev);
                                self.loaded_has_stems = stem_cache_path.is_some();
                                self.piano_roll.selected_note_id = None;
                                self.discard_pass();
                            }
                            // It also replaced any earlier one still asked about.
                            if self
                                .reanalysis_review
                                .as_ref()
                                .is_some_and(|(id, _)| *id == track_id)
                            {
                                self.show_next_review();
                            }
                        }
                        Err(e) => {
                            self.fail_analysis(&track_id, e.to_string());
                            self.record_error("Failed to save analysis result", e);
                        }
                    }
                    self.refresh_track(&track_id);
                }
                WorkerEvent::AnalysisFailed {
                    job_id,
                    track_id,
                    error,
                } => {
                    self.finish_analysis_job(job_id, None);
                    if self.active_job_tokens.get(&track_id) != Some(&job_id) {
                        continue;
                    }
                    self.active_job_tokens.remove(&track_id);
                    self.cancel_flags.remove(&track_id);
                    self.fail_analysis(&track_id, error);
                }
                WorkerEvent::AnalysisCancelled { job_id, track_id } => {
                    self.finish_analysis_job(job_id, None);
                    // `cancel_job` has already updated the track, which may be queued again.
                    if self.active_job_tokens.get(&track_id) == Some(&job_id) {
                        self.cancel_job(&track_id);
                    }
                }
                WorkerEvent::ImportProgress { request_id, batch } => {
                    let Some(at) = self
                        .running_imports
                        .iter()
                        .position(|i| i.request_id == request_id)
                    else {
                        continue;
                    };
                    let mut totals = self.running_imports[at].totals;
                    self.save_import_group(batch, self.running_imports[at].mode, &mut totals);
                    self.running_imports[at].totals = totals;
                    if !self.running_imports[at].is_stopping()
                        && self.status_banner.is_some()
                        && self.status_banner == self.import_banner
                    {
                        self.show_import_banner(format!(
                            "Scanning… tracks added so far: {}",
                            totals.imported
                        ));
                    }
                }
                WorkerEvent::ImportCompleted { request_id, batch } => {
                    if let Some(mut import) = self.end_import(request_id) {
                        self.save_import_group(batch, import.mode, &mut import.totals);
                        self.report_import(import.totals, "");
                    }
                }
                WorkerEvent::ImportCancelled { request_id } => {
                    if let Some(import) = self.end_import(request_id) {
                        self.report_import(import.totals, "Import stopped. ");
                    }
                }
                WorkerEvent::DecodeCompleted {
                    request_id,
                    track_id,
                    decoded,
                    seek_sec,
                } => {
                    if self.finished_loading_take(request_id) {
                        self.audio.send(AudioCommand::PlayTake {
                            sample_rate_hz: decoded.sample_rate_hz,
                            samples: decoded
                                .stereo_interleaved
                                .iter()
                                .step_by(2)
                                .copied()
                                .collect(),
                        });
                        continue;
                    }
                    // Ignore stale decode completions if the user selected another track.
                    if self
                        .active_decode_request
                        .as_ref()
                        .is_none_or(|(id, _, _)| *id != request_id)
                    {
                        continue;
                    }
                    self.active_decode_request = None;
                    self.open_decoded_track(track_id, *decoded, seek_sec);
                }
                WorkerEvent::DecodeFailed {
                    request_id,
                    track_id: _,
                    error,
                } => {
                    if self.finished_loading_take(request_id) {
                        self.record_error("Failed to read the recording", error);
                        continue;
                    }
                    if self
                        .active_decode_request
                        .as_ref()
                        .is_none_or(|(id, _, _)| *id != request_id)
                    {
                        continue;
                    }
                    self.active_decode_request = None;
                    self.loading_track_id = None;
                    self.session_state = SessionState::Idle;
                    self.record_error("Failed to open audio file", error);
                }
                WorkerEvent::TakeSaved { attempt_id, error } => {
                    self.finish_saving_take(&attempt_id, error);
                }
                WorkerEvent::DecodeCancelled {
                    request_id,
                    track_id: _,
                } => {
                    if self
                        .active_decode_request
                        .as_ref()
                        .is_some_and(|(id, _, _)| *id == request_id)
                    {
                        self.active_decode_request = None;
                        self.loading_track_id = None;
                    }
                }
            }
        }

        // Edits saved or undone behind the question leave nothing to ask about, unless it is
        // about deleting. The app does not close by itself, though, as that would look like a
        // crash.
        if !self.melody_unsaved() {
            match self.after_edits {
                Some(AfterEdits::Close) => self.after_edits = None,
                Some(
                    AfterEdits::DeleteTrack(_)
                    | AfterEdits::DeleteProfile(_)
                    | AfterEdits::DeleteAttempt { .. }
                    | AfterEdits::DeleteTake { .. }
                    | AfterEdits::DeleteUnreadableAttempts(_)
                    | AfterEdits::DeleteUnreadablePresets(_),
                )
                | None => {}
                Some(_) => self.discard_edits_and_continue(),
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
                    let was_playing = self.telemetry.playing;
                    if tel.generation_id != prev_gen {
                        // New transport generation (seek/play/loop): flush stale trace & pass samples (PRA-01).
                        self.current_generation_id = tel.generation_id;
                        self.last_finalized_generation_id = None;
                        self.live_trace.clear();
                        self.discard_pass();
                        self.leakage_samples.clear();
                        self.pass_faults.clear();
                    }
                    // Auto-load saved calibration when device signature changes (AUD-03).
                    if tel.route_signature != prev_sig
                        && let Some(sig) = &tel.route_signature
                    {
                        match self.db.load_calibration(sig) {
                            Ok(Some(saved)) => {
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
                            }
                            Ok(None) if prev_sig.is_some() => {
                                self.calibration_status_msg = Some(
                                    "Route or sample rate changed — previous calibration invalidated. Re-run calibration."
                                        .into(),
                                );
                            }
                            Ok(None) => {}
                            Err(e) => {
                                self.record_error("Failed to read saved calibration", e);
                            }
                        }
                    }

                    // Update explicit session state from telemetry.
                    let reached_end = was_playing
                        && !tel.playing
                        && tel.duration_sec > 0.0
                        && (tel.duration_sec - tel.position_sec).abs() < 0.15;

                    self.telemetry = tel;

                    if self.telemetry.mode == PracticeMode::ListenOnly {
                        self.session_state = SessionState::ListenOnly;
                    } else if self.telemetry.count_in_active {
                        self.session_state = SessionState::CountIn;
                    } else if self.telemetry.playing {
                        self.session_state = SessionState::ActiveScoring;
                    } else if reached_end {
                        let finished = self.finalize_pass_score(true);
                        self.advance_progressive_tempo(finished.as_ref(), false);
                        self.session_state = SessionState::Paused;
                    } else if self.session_state == SessionState::ActiveScoring {
                        self.session_state = SessionState::Paused;
                    }
                }
                AudioEvent::PitchFrame(pt) => {
                    // Feed guided range exercise ONLY when active, mic is active,
                    // and no reference tone is playing (PRO-02, Plan 4).
                    let mic_active = matches!(self.telemetry.mic_status, MicStatus::Active { .. });
                    if mic_active
                        && !self.telemetry.reference_tone_active
                        && let Some(ex) = self.range_exercise.as_mut()
                        && ex.active
                        && let Some(rusty_voice_scoring::RangeExerciseEvent::NoteConfirmed {
                            ..
                        }) = ex.feed_pitch(pt.estimate.freq_hz, pt.duration_sec)
                    {
                        ex.step_next_semitone();
                        let next_midi = ex.current_target_midi;
                        self.audio.send(AudioCommand::TriggerReferenceTone {
                            midi: next_midi,
                            duration_sec: 0.75,
                        });
                    }

                    // Feed the warm-up under the same gating: reference tones never count (PRA-04).
                    // Only on the Profile tab, so singing a song never advances a warm-up left running.
                    if mic_active
                        && !self.telemetry.reference_tone_active
                        && self.active_tab == ActiveTab::Profile
                    {
                        let event = self
                            .warmup
                            .as_mut()
                            .and_then(|w| w.feed_pitch(pt.estimate.freq_hz, pt.duration_sec));
                        self.after_warmup_event(event);
                    }

                    // Record observed pitch on profile (never expands comfortable range, PRO-01).
                    if mic_active
                        && !self.telemetry.reference_tone_active
                        && let Some(m) = pt.estimate.midi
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

                    if pt.scorable && self.telemetry.mode != PracticeMode::ListenOnly {
                        self.pass_samples.push(SingerSample {
                            time_sec: pt.song_sec,
                            duration_sec: pt.song_duration_sec,
                            freq_hz: pt.estimate.freq_hz,
                            input_valid: true,
                            clipped: pt.estimate.clipped,
                        });
                    } else if self.telemetry.mode == PracticeMode::ListenOnly
                        && self.telemetry.playing
                    {
                        // Check playback leakage during listen-only playback into a dedicated buffer
                        // so Listen-Only frames can never contaminate or persist as scored attempts.
                        self.leakage_samples.push(SingerSample {
                            time_sec: pt.song_sec,
                            duration_sec: pt.song_duration_sec,
                            freq_hz: pt.estimate.freq_hz,
                            input_valid: true,
                            clipped: pt.estimate.clipped,
                        });
                        if self.leakage_samples.len() >= 150
                            && self.leakage_samples.len().is_multiple_of(50)
                            && detect_playback_leakage(
                                self.active_notes(),
                                &self.leakage_samples,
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
                    let finished = if completed_generation_id == self.current_generation_id {
                        self.finalize_pass_score(true)
                    } else {
                        None
                    };
                    self.current_generation_id = new_generation_id;
                    self.last_finalized_generation_id = None;
                    self.live_trace.clear();
                    self.discard_pass();
                    self.leakage_samples.clear();
                    self.pass_faults.clear();
                    self.advance_progressive_tempo(finished.as_ref(), true);
                }
                AudioEvent::TakeAudio {
                    generation_id,
                    sample_rate_hz,
                    start_frame,
                    samples,
                } => self.collect_take(generation_id, sample_rate_hz, start_frame, &samples),
                AudioEvent::CalibrationCompleted(res) => {
                    self.calibration_status_msg = Some(res.reason.clone());
                    if res.accepted
                        && let Some(sig) = self.telemetry.route_signature.clone()
                    {
                        let rec = CalibrationRecord {
                            signature: sig,
                            measured_offset_sec: res.measured_offset_sec,
                            manual_offset_sec: self.manual_offset_ms_ui / 1_000.0,
                            calibrated_at_utc: self.clock.now_utc_rfc3339(),
                        };
                        if let Err(e) = self.db.save_calibration(&rec) {
                            self.record_error("Failed to persist calibration", e);
                        }
                    }
                }
                AudioEvent::DeviceLost { reason } => {
                    // AUD-04: Pause scoring, mark attempt incomplete, disable monitoring, prompt for route.
                    self.session_state = SessionState::Interrupted;
                    if !self.pass_faults.contains(&AttemptFault::DeviceLoss) {
                        self.pass_faults.push(AttemptFault::DeviceLoss);
                    }
                    self.finalize_pass_score(true);
                    self.live_trace.clear();
                    self.monitoring_enabled_ui = false;
                    self.device_loss_banner = Some(reason);
                    self.devices = self.audio.list_devices();
                }
                AudioEvent::StreamDiscontinuity {
                    reason,
                    generation_id,
                } => {
                    self.session_state = SessionState::Interrupted;
                    if generation_id == self.current_generation_id {
                        if !self
                            .pass_faults
                            .contains(&AttemptFault::StreamDiscontinuity)
                        {
                            self.pass_faults.push(AttemptFault::StreamDiscontinuity);
                        }
                        self.finalize_pass_score(true);
                    }
                    self.live_trace.clear();
                    self.monitoring_enabled_ui = false;
                    // The overrun is the news; add what happened to the recording, if anything.
                    self.status_banner = Some(match self.status_banner.take() {
                        Some(note) if note == TAKE_DROPPED => format!("{reason} {note}"),
                        _ => reason,
                    });
                }
            }
        }
    }
}

/// Opens the library and the folder of takes in `data_dir`, with any problem to report.
///
/// If the database cannot be opened the app runs on temporary storage, and gets no take
/// folder: with no attempts to match, every existing take would look orphaned (Plan 14).
pub fn open_storage(data_dir: &Path) -> (LibraryDb, Option<TakeStore>, Option<String>) {
    let db_path = data_dir.join("library.sqlite");
    match LibraryDb::open(&db_path) {
        Ok(db) => match TakeStore::open(data_dir.join("takes")) {
            Ok(takes) => (db, Some(takes), None),
            Err(e) => (
                db,
                None,
                Some(format!("Failed to open the folder of takes: {e}")),
            ),
        },
        Err(e) => (
            LibraryDb::open_in_memory().expect("failed to open fallback SQLite"),
            None,
            Some(format!(
                "Failed to open library database at {}: {e}. Running with temporary session storage.",
                db_path.display()
            )),
        ),
    }
}

/// Edits a melody made from the analysis with this ID, whose notes are `None` if they could
/// not be read. An uncorrected melody has just what its analysis found (Plan 47).
fn melody_editor(
    auto_notes: Option<Vec<NoteEvent>>,
    rev: &MelodyRevision,
    analysis_id: Option<&str>,
) -> MelodyEditor {
    let uncorrected = !rev.user_modified && analysis_id == Some(rev.analysis_id.as_str());
    match auto_notes.or_else(|| uncorrected.then(|| rev.notes.clone())) {
        Some(auto_notes) => MelodyEditor::new(auto_notes, rev.notes.clone()),
        None => MelodyEditor::without_analysis(rev.notes.clone()),
    }
}

/// Largest MIDI file read. Melody files are a few kilobytes, and the limit keeps
/// reading one on the UI thread short.
const MAX_MIDI_FILE_BYTES: u64 = 1024 * 1024;

fn read_midi_file(path: &Path) -> Result<Vec<MidiPart>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_MIDI_FILE_BYTES {
        return Err("The file is larger than 1 MiB.".into());
    }
    read_midi_parts(&std::fs::read(path).map_err(|e| e.to_string())?)
}

/// Writes the melody and returns how many notes it holds. Only MIDI file names are
/// accepted, so an export can never replace a song.
fn write_midi_file(path: &Path, notes: &[NoteEvent], title: &str) -> Result<usize, String> {
    let is_midi = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mid") || e.eq_ignore_ascii_case("midi"));
    if !is_midi {
        return Err("Choose a file name ending in .mid.".into());
    }
    let count = notes.iter().filter(|n| !n.excluded).count();
    if count == 0 {
        return Err("There are no notes to export.".into());
    }
    std::fs::write(path, write_midi(notes, title)).map_err(|e| e.to_string())?;
    Ok(count)
}

/// `1 note`, `2 notes`.
fn counted(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn unreadable_readout(count: usize, noun: &str) -> Option<String> {
    (count > 0).then(|| format!("Could not read {} for this track.", counted(count, noun)))
}

/// Helper to parse a manual range text pair (PRO-01).
pub fn parse_manual_range(low_str: &str, high_str: &str) -> Option<VocalRange> {
    let low = parse_note_name(low_str)?;
    let high = parse_note_name(high_str)?;
    VocalRange::new(low, high)
}

/// Writes a 16-bit PCM stereo WAV file for the built-in demo warmup track.
fn write_stereo_wav_i16(
    path: &Path,
    sample_rate_hz: u32,
    interleaved: &[i16],
) -> std::io::Result<()> {
    use std::io::Write;
    let data_bytes = (interleaved.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate_hz * 4;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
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
    f.flush()
}
