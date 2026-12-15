//! Offline song analysis: vocal separation, multi-candidate predominant melody
//! tracking, vibrato-aware note segmentation, melody revisions, and background
//! analysis queue (ANA-01..04, LIB-03, Section 5).

pub mod melody;
pub mod queue;
pub mod revision;
pub mod segmentation;
pub mod separator;

pub use melody::{AnalysisInputMode, AnalysisQualityState, AnalysisResult, SongAnalyzer};
pub use queue::{AnalysisJob, AnalysisJobState, AnalysisQueue};
pub use revision::{MelodyEditor, MelodyRevision, ReanalysisReview};
pub use segmentation::{SegmentationConfig, segment_contour_to_notes};
pub use separator::{SeparatedStems, SpectralCenterVocalSeparator, VocalSeparator};
