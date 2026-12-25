//! Injectable application ports for audio, background work, and clocks/IDs.
//!
//! Keeping these traits at the `AppController` boundary lets component and
//! integration tests run deterministically without audio hardware, OS windows,
//! or wall-clock sleeps (Plan 1).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusty_voice_analysis::{AnalysisInputMode, AnalysisMethod, AnalysisResult, SongAnalyzer};
use rusty_voice_audio::{AudioCommand, AudioEngine, AudioEvent, DeviceInventory};
use rusty_voice_library::{DecodedAudio, ScannedImportBatch, TakeStore};
use uuid::Uuid;

/// Port for sending commands to and polling events from the audio engine.
pub trait AudioPort: Send {
    fn list_devices(&self) -> DeviceInventory;
    fn send(&self, cmd: AudioCommand);
    fn poll_events(&self) -> Vec<AudioEvent>;
}

impl AudioPort for AudioEngine {
    fn list_devices(&self) -> DeviceInventory {
        AudioEngine::list_devices(self)
    }

    fn send(&self, cmd: AudioCommand) {
        AudioEngine::send(self, cmd);
    }

    fn poll_events(&self) -> Vec<AudioEvent> {
        AudioEngine::poll_events(self)
    }
}

/// Request sent to the background analysis worker.
#[derive(Debug, Clone)]
pub struct AnalysisRequest {
    pub job_id: u64,
    pub track_id: String,
    pub source_path: PathBuf,
    pub content_hash: String,
    pub mode: AnalysisInputMode,
    pub cancel_flag: Arc<AtomicBool>,
}

/// Request sent to scan, hash, and probe files/folders off the UI thread.
#[derive(Debug, Clone)]
pub struct ImportRequest {
    pub request_id: u64,
    pub paths: Vec<PathBuf>,
    pub cancel_flag: Arc<AtomicBool>,
}

/// Request sent to decode an audio file for playback off the UI thread.
#[derive(Debug, Clone)]
pub struct DecodeRequest {
    pub request_id: u64,
    pub track_id: String,
    pub source_path: PathBuf,
    pub seek_sec: Option<f64>,
    pub cancel_flag: Arc<AtomicBool>,
}

/// Request to write the recording of a saved attempt (Plan 14).
#[derive(Debug, Clone)]
pub struct SaveTakeRequest {
    pub store: TakeStore,
    pub attempt_id: String,
    pub sample_rate_hz: u32,
    pub samples: Vec<i16>,
}

impl SaveTakeRequest {
    /// Writes the take and reports how it went.
    #[must_use]
    pub fn run(self) -> WorkerEvent {
        let saved = self
            .store
            .save(&self.attempt_id, self.sample_rate_hz, &self.samples);
        WorkerEvent::TakeSaved {
            attempt_id: self.attempt_id,
            error: saved.err().map(|e| e.to_string()),
        }
    }
}

/// Events emitted from the background worker pool back to the controller.
pub enum WorkerEvent {
    AnalysisProgress {
        job_id: u64,
        track_id: String,
        progress: f32,
    },
    AnalysisCompleted {
        job_id: u64,
        track_id: String,
        result: Box<AnalysisResult>,
        stem_cache_path: Option<String>,
    },
    AnalysisFailed {
        job_id: u64,
        track_id: String,
        error: String,
    },
    AnalysisCancelled {
        job_id: u64,
        track_id: String,
    },
    /// Files read since the last such event, while the import goes on (Plan 16).
    ImportProgress {
        request_id: u64,
        batch: ScannedImportBatch,
    },
    /// The import has ended; `batch` holds what no `ImportProgress` has carried.
    ImportCompleted {
        request_id: u64,
        batch: ScannedImportBatch,
    },
    ImportCancelled {
        request_id: u64,
    },
    DecodeCompleted {
        request_id: u64,
        track_id: String,
        decoded: Box<DecodedAudio>,
        seek_sec: Option<f64>,
    },
    DecodeFailed {
        request_id: u64,
        track_id: String,
        error: String,
    },
    DecodeCancelled {
        request_id: u64,
        track_id: String,
    },
    TakeSaved {
        attempt_id: String,
        error: Option<String>,
    },
}

/// Error returned when submitting work to a bounded worker channel fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerSubmitError {
    QueueFull,
    Disconnected,
}

/// Port for background offline analysis, folder scanning/probing, and decoding.
pub trait WorkerPort: Send {
    /// How a full mix submitted now would be analysed.
    fn analysis_method(&self) -> AnalysisMethod;
    fn submit_analysis(&self, req: AnalysisRequest) -> Result<(), WorkerSubmitError>;
    fn submit_import(&self, req: ImportRequest) -> Result<(), WorkerSubmitError>;
    fn submit_decode(&self, req: DecodeRequest) -> Result<(), WorkerSubmitError>;
    fn submit_save_take(&self, req: SaveTakeRequest) -> Result<(), WorkerSubmitError>;
    fn poll_events(&self) -> Vec<WorkerEvent>;
    fn update_cache_budget(&self, budget_bytes: u64);
}

/// Injectable clock and UUID source for deterministic tests.
pub trait ClockPort: Send + Sync {
    fn now_utc_rfc3339(&self) -> String;
    fn next_id(&self) -> String;
}

/// Production wall-clock and UUIDv4 implementation.
#[derive(Debug, Default)]
pub struct SystemClock;

impl ClockPort for SystemClock {
    fn now_utc_rfc3339(&self) -> String {
        Utc::now().to_rfc3339()
    }

    fn next_id(&self) -> String {
        Uuid::new_v4().to_string()
    }
}

/// Deterministic clock and ID generator for reproducible tests.
#[derive(Debug)]
pub struct DeterministicClock {
    seq: AtomicU64,
}

impl Default for DeterministicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl DeterministicClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(1),
        }
    }
}

impl ClockPort for DeterministicClock {
    fn now_utc_rfc3339(&self) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        format!("2026-12-15T00:{:02}:{:02}Z", (n / 60) % 60, n % 60)
    }

    fn next_id(&self) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        format!("id-{n:06}")
    }
}

/// Shared state for [`FakeAudioPort`], inspectable from tests via [`FakeAudioHandle`].
#[derive(Default)]
struct FakeAudioState {
    devices: DeviceInventory,
    sent_commands: Vec<AudioCommand>,
    pending_events: VecDeque<AudioEvent>,
}

/// Test handle for inspecting commands sent to and injecting events from [`FakeAudioPort`].
#[derive(Clone)]
pub struct FakeAudioHandle {
    state: Arc<Mutex<FakeAudioState>>,
}

impl FakeAudioHandle {
    pub fn set_devices(&self, devices: DeviceInventory) {
        self.state.lock().expect("fake audio mutex").devices = devices;
    }

    pub fn push_event(&self, event: AudioEvent) {
        self.state
            .lock()
            .expect("fake audio mutex")
            .pending_events
            .push_back(event);
    }

    pub fn take_commands(&self) -> Vec<AudioCommand> {
        std::mem::take(&mut self.state.lock().expect("fake audio mutex").sent_commands)
    }

    pub fn command_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake audio mutex")
            .sent_commands
            .len()
    }
}

/// Deterministic fake audio port that never opens hardware streams.
pub struct FakeAudioPort {
    state: Arc<Mutex<FakeAudioState>>,
}

impl FakeAudioPort {
    #[must_use]
    pub fn new_pair() -> (Self, FakeAudioHandle) {
        let state = Arc::new(Mutex::new(FakeAudioState::default()));
        (
            Self {
                state: Arc::clone(&state),
            },
            FakeAudioHandle { state },
        )
    }
}

impl AudioPort for FakeAudioPort {
    fn list_devices(&self) -> DeviceInventory {
        self.state.lock().expect("fake audio mutex").devices.clone()
    }

    fn send(&self, cmd: AudioCommand) {
        self.state
            .lock()
            .expect("fake audio mutex")
            .sent_commands
            .push(cmd);
    }

    fn poll_events(&self) -> Vec<AudioEvent> {
        let mut guard = self.state.lock().expect("fake audio mutex");
        guard.pending_events.drain(..).collect()
    }
}

/// Shared state for [`FakeWorkerPort`], controllable from tests via [`FakeWorkerHandle`].
#[derive(Default)]
struct FakeWorkerState {
    analysis_requests: Vec<AnalysisRequest>,
    import_requests: Vec<ImportRequest>,
    decode_requests: Vec<DecodeRequest>,
    save_requests: Vec<SaveTakeRequest>,
    pending_events: VecDeque<WorkerEvent>,
    cache_budgets: Vec<u64>,
    reject_analysis_full: bool,
}

#[derive(Clone)]
pub struct FakeWorkerHandle {
    state: Arc<Mutex<FakeWorkerState>>,
}

impl FakeWorkerHandle {
    pub fn push_event(&self, event: WorkerEvent) {
        self.state
            .lock()
            .expect("fake worker mutex")
            .pending_events
            .push_back(event);
    }

    pub fn take_analysis_requests(&self) -> Vec<AnalysisRequest> {
        std::mem::take(
            &mut self
                .state
                .lock()
                .expect("fake worker mutex")
                .analysis_requests,
        )
    }

    pub fn take_import_requests(&self) -> Vec<ImportRequest> {
        std::mem::take(
            &mut self
                .state
                .lock()
                .expect("fake worker mutex")
                .import_requests,
        )
    }

    pub fn take_decode_requests(&self) -> Vec<DecodeRequest> {
        std::mem::take(
            &mut self
                .state
                .lock()
                .expect("fake worker mutex")
                .decode_requests,
        )
    }

    /// Takes the controller asked to have written.
    #[must_use]
    pub fn take_save_requests(&self) -> Vec<SaveTakeRequest> {
        std::mem::take(&mut self.state.lock().expect("fake worker mutex").save_requests)
    }

    pub fn set_reject_analysis_full(&self, reject: bool) {
        self.state
            .lock()
            .expect("fake worker mutex")
            .reject_analysis_full = reject;
    }

    pub fn cache_budgets(&self) -> Vec<u64> {
        self.state
            .lock()
            .expect("fake worker mutex")
            .cache_budgets
            .clone()
    }
}

/// Deterministic fake background worker port that runs no background threads.
pub struct FakeWorkerPort {
    state: Arc<Mutex<FakeWorkerState>>,
}

impl FakeWorkerPort {
    #[must_use]
    pub fn new_pair() -> (Self, FakeWorkerHandle) {
        let state = Arc::new(Mutex::new(FakeWorkerState::default()));
        (
            Self {
                state: Arc::clone(&state),
            },
            FakeWorkerHandle { state },
        )
    }
}

impl WorkerPort for FakeWorkerPort {
    fn analysis_method(&self) -> AnalysisMethod {
        SongAnalyzer::default().method()
    }

    fn submit_analysis(&self, req: AnalysisRequest) -> Result<(), WorkerSubmitError> {
        let mut guard = self.state.lock().expect("fake worker mutex");
        if guard.reject_analysis_full {
            return Err(WorkerSubmitError::QueueFull);
        }
        guard.analysis_requests.push(req);
        Ok(())
    }

    fn submit_import(&self, req: ImportRequest) -> Result<(), WorkerSubmitError> {
        self.state
            .lock()
            .expect("fake worker mutex")
            .import_requests
            .push(req);
        Ok(())
    }

    fn submit_decode(&self, req: DecodeRequest) -> Result<(), WorkerSubmitError> {
        self.state
            .lock()
            .expect("fake worker mutex")
            .decode_requests
            .push(req);
        Ok(())
    }

    fn submit_save_take(&self, req: SaveTakeRequest) -> Result<(), WorkerSubmitError> {
        self.state
            .lock()
            .expect("fake worker mutex")
            .save_requests
            .push(req);
        Ok(())
    }

    fn poll_events(&self) -> Vec<WorkerEvent> {
        let mut guard = self.state.lock().expect("fake worker mutex");
        guard.pending_events.drain(..).collect()
    }

    fn update_cache_budget(&self, budget_bytes: u64) {
        self.state
            .lock()
            .expect("fake worker mutex")
            .cache_budgets
            .push(budget_bytes);
    }
}

/// Injectable file/folder picker boundary for synchronous UI dialogs (used by `egui`;
/// `gpui` uses its native async `cx.prompt_for_paths` platform API).
pub trait FilePickerPort: Send {
    fn pick_audio_files(&self) -> Option<Vec<PathBuf>>;
    fn pick_folder(&self) -> Option<PathBuf>;
    fn pick_relink_file(&self) -> Option<PathBuf>;
    fn pick_midi_file(&self) -> Option<PathBuf>;
    /// Asks where to save a MIDI file, suggesting `file_name`.
    fn save_midi_file(&self, file_name: &str) -> Option<PathBuf>;
}

/// Production file picker backed by `rfd::FileDialog`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RfdFilePicker;

impl FilePickerPort for RfdFilePicker {
    fn pick_audio_files(&self) -> Option<Vec<PathBuf>> {
        rfd::FileDialog::new()
            .add_filter("Audio (FLAC, MP3, WAV)", &["flac", "mp3", "wav"])
            .pick_files()
    }

    fn pick_folder(&self) -> Option<PathBuf> {
        rfd::FileDialog::new().pick_folder()
    }

    fn pick_relink_file(&self) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .add_filter("Audio (FLAC, MP3, WAV)", &["flac", "mp3", "wav"])
            .pick_file()
    }

    fn pick_midi_file(&self) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .add_filter("MIDI", &["mid", "midi"])
            .pick_file()
    }

    fn save_midi_file(&self, file_name: &str) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .add_filter("MIDI", &["mid", "midi"])
            .set_file_name(file_name)
            .save_file()
    }
}

#[derive(Default)]
struct FakeFilePickerState {
    next_files: VecDeque<Option<Vec<PathBuf>>>,
    next_folders: VecDeque<Option<PathBuf>>,
    next_relink: VecDeque<Option<PathBuf>>,
    next_midi: VecDeque<Option<PathBuf>>,
    files_prompts: usize,
    folder_prompts: usize,
    relink_prompts: usize,
    midi_prompts: usize,
}

#[derive(Clone)]
pub struct FakeFilePickerHandle {
    state: Arc<Mutex<FakeFilePickerState>>,
}

impl FakeFilePickerHandle {
    pub fn queue_files(&self, response: Option<Vec<PathBuf>>) {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .next_files
            .push_back(response);
    }

    pub fn queue_folder(&self, response: Option<PathBuf>) {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .next_folders
            .push_back(response);
    }

    pub fn queue_relink_file(&self, response: Option<PathBuf>) {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .next_relink
            .push_back(response);
    }

    /// Answers the next MIDI open or save dialogue.
    pub fn queue_midi_path(&self, response: Option<PathBuf>) {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .next_midi
            .push_back(response);
    }

    /// MIDI open and save dialogues shown so far.
    #[must_use]
    pub fn midi_prompt_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .midi_prompts
    }

    #[must_use]
    pub fn files_prompt_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .files_prompts
    }

    #[must_use]
    pub fn folder_prompt_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .folder_prompts
    }

    #[must_use]
    pub fn relink_prompt_count(&self) -> usize {
        self.state
            .lock()
            .expect("fake file picker mutex")
            .relink_prompts
    }
}

pub struct FakeFilePicker {
    state: Arc<Mutex<FakeFilePickerState>>,
}

impl FakeFilePicker {
    #[must_use]
    pub fn new_pair() -> (Self, FakeFilePickerHandle) {
        let state = Arc::new(Mutex::new(FakeFilePickerState::default()));
        (
            Self {
                state: Arc::clone(&state),
            },
            FakeFilePickerHandle { state },
        )
    }
}

impl FilePickerPort for FakeFilePicker {
    fn pick_audio_files(&self) -> Option<Vec<PathBuf>> {
        let mut guard = self.state.lock().expect("fake file picker mutex");
        guard.files_prompts += 1;
        guard.next_files.pop_front().flatten()
    }

    fn pick_folder(&self) -> Option<PathBuf> {
        let mut guard = self.state.lock().expect("fake file picker mutex");
        guard.folder_prompts += 1;
        guard.next_folders.pop_front().flatten()
    }

    fn pick_relink_file(&self) -> Option<PathBuf> {
        let mut guard = self.state.lock().expect("fake file picker mutex");
        guard.relink_prompts += 1;
        guard.next_relink.pop_front().flatten()
    }

    fn pick_midi_file(&self) -> Option<PathBuf> {
        let mut guard = self.state.lock().expect("fake file picker mutex");
        guard.midi_prompts += 1;
        guard.next_midi.pop_front().flatten()
    }

    fn save_midi_file(&self, _file_name: &str) -> Option<PathBuf> {
        self.pick_midi_file()
    }
}
