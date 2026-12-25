//! Search, filtering, and fit-based sorting for the library catalogue (LIB-04).

use rusty_voice_analysis::AnalysisInputMode;
use rusty_voice_scoring::{FitSummary, RangeSummary, VocalRange, compute_fit_summary};

use crate::db::{TrackAnalysisStatus, TrackRecord};

/// Enriched track item combining catalogue metadata with song range and personal fit.
#[derive(Debug, Clone)]
pub struct TrackListItem {
    pub track: TrackRecord,
    pub range_summary: Option<RangeSummary>,
    pub fit_summary: Option<FitSummary>,
    /// The mode to analyse the track in again, when an earlier version of the app
    /// analysed it another way (Plan 20).
    pub outdated: Option<AnalysisInputMode>,
}

/// Filter criteria for the library browser (LIB-04).
#[derive(Debug, Clone, Default)]
pub struct LibraryFilter {
    /// Free-text search matching title, artist, or album (case-insensitive).
    pub search_query: String,
    pub status_filter: Option<TrackAnalysisStatus>,
    /// Minimum lowest sustained/detected MIDI note.
    pub min_low_midi: Option<f64>,
    /// Maximum highest sustained/detected MIDI note.
    pub max_high_midi: Option<f64>,
    /// Minimum reliable vocal duration ratio in `[0.0, 1.0]`.
    pub min_confidence_share: Option<f64>,
    /// Minimum fit percentage in `[0.0, 1.0]` (uses best suggested shift or original).
    pub min_fit_ratio: Option<f64>,
    pub only_available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LibrarySort {
    #[default]
    TitleAsc,
    ArtistAsc,
    OriginalFitDesc,
    BestFitDesc,
    HighestNoteAsc,
}

/// Computes `TrackListItem`s and applies LIB-04 filters and sorting.
#[must_use]
pub fn filter_and_sort_tracks(
    items: &[TrackListItem],
    filter: &LibraryFilter,
    sort: LibrarySort,
) -> Vec<TrackListItem> {
    let q = filter.search_query.trim().to_ascii_lowercase();

    let mut filtered: Vec<TrackListItem> = items
        .iter()
        .filter(|item| {
            if filter.only_available && !item.track.available {
                return false;
            }
            if !q.is_empty() {
                let hay = format!(
                    "{} {} {}",
                    item.track.title.to_ascii_lowercase(),
                    item.track.artist.to_ascii_lowercase(),
                    item.track.album.to_ascii_lowercase()
                );
                if !hay.contains(&q) {
                    return false;
                }
            }
            if let Some(st) = filter.status_filter
                && item.track.analysis_status != st
            {
                return false;
            }
            if let Some(min_low) = filter.min_low_midi {
                let low = item
                    .range_summary
                    .as_ref()
                    .and_then(|r| r.sustained_low.as_ref().or(r.detected_low.as_ref()))
                    .map(|e| e.midi);
                if low.is_none_or(|l| l < min_low) {
                    return false;
                }
            }
            if let Some(max_high) = filter.max_high_midi {
                let high = item
                    .range_summary
                    .as_ref()
                    .and_then(|r| r.sustained_high.as_ref().or(r.detected_high.as_ref()))
                    .map(|e| e.midi);
                if high.is_none_or(|h| h > max_high) {
                    return false;
                }
            }
            if let Some(min_conf) = filter.min_confidence_share {
                let share = item.range_summary.as_ref().map(|r| {
                    let total = r.reliable_duration_sec + r.uncertain_duration_sec;
                    if total > 0.0 {
                        r.reliable_duration_sec / total
                    } else {
                        0.0
                    }
                });
                if share.is_none_or(|s| s < min_conf) {
                    return false;
                }
            }
            if let Some(min_fit) = filter.min_fit_ratio {
                let best = item
                    .fit_summary
                    .as_ref()
                    .and_then(|f| f.suggested.as_ref().map(|s| s.fit_ratio))
                    .unwrap_or(0.0);
                if best < min_fit {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    match sort {
        LibrarySort::TitleAsc => filtered.sort_by(|a, b| {
            a.track
                .title
                .to_ascii_lowercase()
                .cmp(&b.track.title.to_ascii_lowercase())
        }),
        LibrarySort::ArtistAsc => filtered.sort_by(|a, b| {
            a.track
                .artist
                .to_ascii_lowercase()
                .cmp(&b.track.artist.to_ascii_lowercase())
                .then_with(|| a.track.title.cmp(&b.track.title))
        }),
        LibrarySort::OriginalFitDesc => filtered.sort_by(|a, b| {
            let fa = a
                .fit_summary
                .as_ref()
                .filter(|f| f.withheld_reason.is_none())
                .map_or(-1.0, |f| f.original.fit_ratio);
            let fb = b
                .fit_summary
                .as_ref()
                .filter(|f| f.withheld_reason.is_none())
                .map_or(-1.0, |f| f.original.fit_ratio);
            fb.total_cmp(&fa)
        }),
        LibrarySort::BestFitDesc => filtered.sort_by(|a, b| {
            let fa = a
                .fit_summary
                .as_ref()
                .and_then(|f| f.suggested.as_ref())
                .map_or(-1.0, |s| s.fit_ratio);
            let fb = b
                .fit_summary
                .as_ref()
                .and_then(|f| f.suggested.as_ref())
                .map_or(-1.0, |s| s.fit_ratio);
            fb.total_cmp(&fa)
        }),
        LibrarySort::HighestNoteAsc => filtered.sort_by(|a, b| {
            let ha = a
                .range_summary
                .as_ref()
                .and_then(|r| r.sustained_high.as_ref().or(r.detected_high.as_ref()))
                .map_or(f64::INFINITY, |e| e.midi);
            let hb = b
                .range_summary
                .as_ref()
                .and_then(|r| r.sustained_high.as_ref().or(r.detected_high.as_ref()))
                .map_or(f64::INFINITY, |e| e.midi);
            ha.total_cmp(&hb)
        }),
    }

    filtered
}

/// Helper to build a `TrackListItem` for a track given its latest notes and optional profile range.
#[must_use]
pub fn build_track_list_item(
    track: TrackRecord,
    notes: Option<&[rusty_voice_scoring::NoteEvent]>,
    comfortable_range: Option<VocalRange>,
) -> TrackListItem {
    let range_summary = notes.map(rusty_voice_scoring::compute_range_summary);
    let fit_summary = notes
        .zip(comfortable_range)
        .map(|(n, r)| compute_fit_summary(n, r));
    TrackListItem {
        track,
        range_summary,
        fit_summary,
        outdated: None,
    }
}
