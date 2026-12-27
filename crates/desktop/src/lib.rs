//! Rusty Voice desktop application library exposing the framework-independent
//! [`controller::AppController`], injectable [`ports`], pure piano-roll geometry,
//! and [`app::RustyVoiceApp`] egui shell for both native execution and headless
//! deterministic component/UI testing (Plan 1).

pub mod app;
pub mod cli;
pub mod controller;
#[cfg(feature = "gpui")]
pub mod gpui_app;
#[cfg(target_os = "macos")]
pub mod macos_quit;
pub mod piano_roll;
pub mod ports;
#[cfg(feature = "ui-test")]
pub mod ui_testing;
pub mod views_audio;
pub mod views_library;
pub mod views_practice;
pub mod views_profile;
pub mod worker;

pub use app::RustyVoiceApp;
pub use controller::{ActiveTab, AppController, SessionState, parse_manual_range};
pub use ports::{
    AnalysisRequest, AudioPort, ClockPort, DecodeRequest, DeterministicClock, FakeAudioHandle,
    FakeAudioPort, FakeFilePicker, FakeFilePickerHandle, FakeWorkerHandle, FakeWorkerPort,
    FilePickerPort, ImportRequest, RfdFilePicker, SaveTakeRequest, SystemClock, WorkerEvent,
    WorkerPort, WorkerSubmitError,
};
