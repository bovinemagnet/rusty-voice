//! Offline song analysis: vocal separation, multi-candidate predominant melody
//! tracking, vibrato-aware note segmentation, melody revisions, and background
//! analysis queue (ANA-01..04, LIB-03, Section 5).

pub mod eval;
pub mod melody;
pub mod midi;
pub mod queue;
pub mod revision;
pub mod segmentation;

pub use eval::{
    AnnotatedFrame, CorpusCategory, CorpusManifest, CorpusSplit, CorpusTrackEntry,
    ExpectedSustainedRange, TrackEvalMetrics, evaluate_track, sustained_range_pass_rate,
};
pub use melody::{
    ANALYSIS_ALGORITHM_VERSION, AnalysisError, AnalysisInputMode, AnalysisMethod,
    AnalysisQualityState, AnalysisResult, SongAnalyzer,
};
pub use midi::{MidiNote, MidiPart, read_midi_parts, write_midi};
pub use queue::{AnalysisJob, AnalysisJobState, AnalysisQueue};
pub use revision::{
    MelodyEditor, MelodyRevision, ReanalysisReview, is_correction, removed_spans, separate_note_ids,
};
pub use rusty_voice_separator::{
    SeparatedStems, SeparationError, SpectralCenterVocalSeparator, VocalSeparator,
};
pub use segmentation::{SegmentationConfig, segment_contour_to_notes};
