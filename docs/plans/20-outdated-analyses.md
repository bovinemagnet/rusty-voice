# Plan 20 — Mark old analyses as out of date

Status (25 December 2026): merged (PR #14), headless-tested only. Requirements: ANA-03, ANA-04, LIB-03, HIS-01; PRD section 8. Depends on Plans 3, 16 and 17.

**Goal:** When the analysis method changes, a singer can see which tracks were analysed the old way and choose when to analyse them again.

**Before this plan:** each stored analysis named the versions that made it, but nothing compared them with the current ones.

**Nothing was marked at first,** as the versions had not changed since the first commit. [Plan 54](54-entries-read-on-time.md) is the first to change one. The marks appear once a release changes `ANALYSIS_ALGORITHM_VERSION` or the separator.

## Behaviour

1. A track is out of date when its melody algorithm differs from the current one or, for a full mix, its separator does. An isolated vocal is not separated, so a new separator does not affect it.
2. Such a track has "· earlier analysis" in the list and a note in the inspector. Its melody, range and history stay usable.
3. Above the filters, the library says how many there are and offers `Analyse Again`. Nothing is analysed until it is clicked, as a large library can take a long time.
4. Each track is analysed in the mode used before. These jobs run after imports and single re-analyses, and can be paused, prioritised or cancelled in the queue. A cancelled track is offered again.
5. Left out until it can be done: a track already queued, one whose file is missing, and the open track while its melody has unsaved edits.
6. A track with corrected notes still asks before replacing them (ANA-04). Several are asked about one after another, and the window now names the track. Declining keeps the old analysis, so the track stays marked.

Three defects mattered more with many analyses, and are fixed:

- Only one review was held. A second replaced it on screen, and the first came back only after a restart.
- An analysis left waiting could stay in the database unasked about: after a newer one was saved, or after the corrections were reset. The first is now removed when the newer one is saved. The second is removed when the next review is looked for, and its track is offered again. ([Plan 21](21-unsaved-melody-edits.md) now uses it instead.)
- An analysis or accepted review that replaced the open melody during a pass left the notes already sung to be scored against the new melody (HIS-01). They are now discarded, as when a MIDI melody is imported.

## Storage

Schema version 3 adds `algorithm_version` and `separator_version` to `tracks`, written with each new analysis. The list reads these, never the analysis, which holds the whole pitch contour.

The upgrade fills them in once, when the library is first opened. It reads only the start of each analysis. For 150 analyses of four-minute songs (3.8 MB each) in a release build on an Apple silicon Mac, this took 0.010 s per 1000 tracks; reading them whole took 11.6 s. The files were probably in the system's cache, so a first start may be slower. A damaged analysis is left unmarked.

## Components

- `crates/analysis/src/melody.rs`: `AnalysisMethod`, `redo_mode`, `SongAnalyzer::method`.
- `crates/library/src/db.rs`: the upgrade, `analysis_method`, `read_stored_method`, `tracks_waiting_for_review`; `TrackListItem::outdated` in `query.rs`. `rusqlite` gains its `blob` feature; no dependency is added.
- `crates/desktop/src/ports.rs`, `worker.rs`: the worker says which method it uses, so the comparison cannot differ from what a new analysis would do.
- `crates/desktop/src/controller.rs`: `outdated_notice`, `reanalyse_outdated`, `show_next_review`, `review_prompt`.
- `views_library.rs`, `app.rs`, `gpui_app/views.rs`, `gpui_app/mod.rs`: the marks, the button and the review window.

## Slices

- [x] **Method.** Red: which changes make an analysis out of date, and in which mode it is redone.
- [x] **Library.** Red: the method follows the analysis in use, and is filled in for a version 2 library.
- [x] **Controller.** Red: marking without starting anything, queueing, tracks left out, all-or-nothing saving, reviews in turn, and notes sung before a replacement.
- [x] **Controls.** Red: the notice is missing in both frontends.
- [x] Full validation, and `ui_compare`.

## Tests

Test seams: `FakeWorkerPort`, temporary databases, and `schema_v1.sql` with version 2's additions. For the controls, a marker file makes the test app start as a later version with another separator version; the worker, analysis and database are real.

- `melody.rs`: `an_analysis_is_redone_in_its_own_mode_when_its_method_has_changed`, `a_fresh_analysis_is_up_to_date_in_both_modes`, `segmentation_settings_belong_to_the_algorithm_version`.
- `db_contracts.rs`: `the_method_of_a_track_is_that_of_the_analysis_in_use`, `a_new_analysis_replaces_one_still_waiting_for_review`, `a_version_2_library_learns_how_its_tracks_were_analysed`.
- `controller_contracts.rs`: `opening_a_library_marks_earlier_analyses_and_starts_none`, `earlier_analyses_are_redone_in_their_own_mode_once_asked`, `tracks_that_cannot_be_analysed_again_now_are_left_out`, `queueing_earlier_analyses_is_all_or_nothing`, `corrected_tracks_are_reviewed_one_after_another`, `a_waiting_track_whose_corrections_were_undone_is_offered_again`, `a_melody_replaced_mid_pass_discards_what_was_sung`.
- `ui_buttons.rs`: `egui_analyse_earlier_tracks_again`, `gpui_analyse_earlier_tracks_again`.

All failed first except the second and third in `melody.rs`, which guard existing facts. The two tests for an analysis left waiting were added after the final review found the gap; the controller one was seen to fail with its fix taken out. Twenty-three breakages were made on purpose, and five more in the review code after that fix. All were caught.

The controller tests' synthetic analysis now carries the current version instead of `test-v1`, which would have marked every track.

## Known limitations

- **Someone must change the version.** There is still no settings hash, which the PRD asks for. The segmentation settings are fixed in the code, so a test ties their values to `melody-v1` instead. Other changes to the melody code need a version change by hand, or nothing is marked.
- Any different version counts as earlier, so opening the library in an older app marks tracks analysed by a newer one.
- Edits made to a track after it was queued, and not saved, are lost when its analysis ends, unless its saved melody already has corrections. This is existing behaviour (Plan 13), but more likely with a long queue. (Fixed in [Plan 21](21-unsaved-melody-edits.md).)
- A new analysis is a new melody, so later attempts are not compared with earlier ones (HIS-01).

## Commands

As in [Plan 16](16-incremental-import.md#commands), the four ONNX commands in `.github/workflows/ci.yml`, and the offline smoke check.

## Remaining validation

- In a native window: the notice, marks and successive reviews, with large labels and a screen reader.
- The upgrade of a large real library.
