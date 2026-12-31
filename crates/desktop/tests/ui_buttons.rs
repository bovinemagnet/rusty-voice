//! Comprehensive end-to-end button-press test suite exercising every button,
//! toggle, checkbox, banner action, modal action, and file/folder picker across
//! all four screens through real rendered controls on both `egui` and `gpui`.

#[cfg(feature = "gpui")]
use rusty_voice_desktop::ui_testing::GpuiDriver;
use rusty_voice_desktop::ui_testing::{ButtonTestDriver, EguiDriver, NEWER_APP_MARKER};
use rusty_voice_ui_test::Action;

fn click(d: &mut dyn ButtonTestDriver, name: &str) {
    d.act(&Action::Click(name.into())).unwrap_or_else(|e| {
        panic!(
            "[{}] failed to click {name:?}: {e}\nelements: {:?}",
            d.frontend(),
            d.elements()
        )
    });
}

fn click_containing(d: &mut dyn ButtonTestDriver, substr: &str) {
    d.act(&Action::ClickContaining(substr.into()))
        .unwrap_or_else(|e| {
            panic!(
                "[{}] failed to click containing {substr:?}: {e}\nelements: {:?}",
                d.frontend(),
                d.elements()
            )
        });
}

fn type_text(d: &mut dyn ButtonTestDriver, field: &str, value: &str) {
    d.act(&Action::Text {
        field: field.into(),
        value: value.into(),
    })
    .unwrap_or_else(|e| {
        panic!(
            "[{}] failed to type {value:?} into {field:?}: {e}\nelements: {:?}",
            d.frontend(),
            d.elements()
        )
    });
}

fn wait_visible(d: &mut dyn ButtonTestDriver, text: &str) {
    d.wait_visible(text)
        .unwrap_or_else(|e| panic!("[{}] {e}", d.frontend()));
}

fn is_checked(d: &dyn ButtonTestDriver, name: &str) -> Option<bool> {
    d.elements()
        .into_iter()
        .find(|e| e.name == name)
        .and_then(|e| e.checked)
}

fn has_visible(d: &dyn ButtonTestDriver, substr: &str) -> bool {
    d.elements()
        .iter()
        .any(|e| e.name.contains(substr) || e.value.as_deref().is_some_and(|v| v.contains(substr)))
}

fn scenario_top_nav_and_global_banners(d: &mut dyn ButtonTestDriver) {
    // 1. All 4 top-bar navigation tabs + Practice empty-state "Go to Library" button.
    click(d, "Practice");
    wait_visible(d, "No Track Loaded");
    click(d, "Go to Library");
    wait_visible(d, "Track Range & Fit Inspector");

    click(d, "Profile & Range");
    wait_visible(d, "Singer Profiles & Vocal Range");

    click(d, "Audio & Privacy");
    wait_visible(d, "Audio Setup, Timing Calibration & Privacy");

    click(d, "Library");
    wait_visible(d, "Track Range & Fit Inspector");

    // 2. Top-bar accessibility checkboxes: Reduced Motion & High Contrast (toggle ON and OFF).
    assert_eq!(is_checked(d, "Reduced Motion"), Some(false));
    click(d, "Reduced Motion");
    assert_eq!(is_checked(d, "Reduced Motion"), Some(true));
    assert!(d.evidence().unwrap().reduced_motion);
    click(d, "Reduced Motion");
    assert_eq!(is_checked(d, "Reduced Motion"), Some(false));

    assert_eq!(is_checked(d, "High Contrast"), Some(false));
    click(d, "High Contrast");
    assert_eq!(is_checked(d, "High Contrast"), Some(true));
    click(d, "High Contrast");
    assert_eq!(is_checked(d, "High Contrast"), Some(false));

    // 3. Status banner dismiss button ("×").
    click(d, "Rescan Missing");
    wait_visible(d, "Library rescan complete:");
    click(d, "×");
    assert!(
        !has_visible(d, "Library rescan complete:"),
        "[{}] status banner was not dismissed by ×",
        d.frontend()
    );

    // 4. Device-loss banner: "Open Audio Setup" and "Dismiss".
    click(d, "Audio & Privacy");
    click(d, "Test Device-Loss Safety (AUD-04)");
    wait_visible(d, "Audio Route Interrupted:");
    click(d, "Library");
    click(d, "Open Audio Setup");
    wait_visible(d, "Audio Setup, Timing Calibration & Privacy");
    click(d, "Dismiss");
    assert!(
        !has_visible(d, "Audio Route Interrupted:"),
        "[{}] device-loss banner was not dismissed",
        d.frontend()
    );
}

fn scenario_library_all_buttons(d: &mut dyn ButtonTestDriver) {
    // 1. Import mode buttons: "Full Mix" and "Isolated Vocal".
    click(d, "Full Mix");
    assert_eq!(is_checked(d, "Full Mix"), Some(true));
    click(d, "Isolated Vocal");
    assert_eq!(is_checked(d, "Isolated Vocal"), Some(true));

    // 2. "Add Files…" button using each frontend's real file picker flow.
    let fixture = d.fixture_path();
    d.click_add_files_and_select(Some(vec![fixture.clone()]))
        .expect("Add Files… flow");
    wait_visible(d, "Analysis Queue (0 active/pending");
    assert_eq!(d.evidence().unwrap().tracks, 1);

    // 3. "Scan Folder…" button importing a separate track from a nested folder.
    let sub_dir = d.root_dir().join("scan_sub");
    std::fs::create_dir_all(&sub_dir).unwrap();
    let second_wav = sub_dir.join("folder-track.wav");
    let mono = rusty_voice_fixtures::synth_vocal_tone(261.63, 3.0, 44_100, 0.35, 0.0);
    let stereo: Vec<_> = mono.into_iter().flat_map(|s| [s, s]).collect();
    rusty_voice_fixtures::write_wav_pcm16(&second_wav, 44_100, 2, &stereo).unwrap();

    d.click_scan_folder_and_select(Some(sub_dir))
        .expect("Scan Folder… flow");
    wait_visible(d, "folder-track —");
    wait_visible(d, "Analysis Queue (0 active/pending");
    assert_eq!(d.evidence().unwrap().tracks, 2);

    // 4. "Create Demo Warmup Track" button (writes into isolated demo_tracks_dir).
    click(d, "Create Demo Warmup Track");
    wait_visible(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    wait_visible(d, "Analysis Queue (0 active/pending");
    assert_eq!(d.evidence().unwrap().tracks, 3);

    // 5. "Available Only" filter checkbox.
    click(d, "Available Only");
    assert_eq!(is_checked(d, "Available Only"), Some(true));
    click(d, "Available Only");
    assert_eq!(is_checked(d, "Available Only"), Some(false));

    // 6. Analysis Queue header + "Pause Queue" / "Resume Queue".
    if !has_visible(d, "Pause Queue") {
        click_containing(d, "Analysis Queue (");
    }
    wait_visible(d, "Pause Queue");
    click(d, "Pause Queue");
    wait_visible(d, "Resume Queue");
    click(d, "Resume Queue");
    wait_visible(d, "Pause Queue");

    // 7. Select demo track, click all 5 comfort rating stars (1★..5★).
    click_containing(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    for star in ["1★", "2★", "3★", "4★", "5★"] {
        click(d, star);
        assert_eq!(is_checked(d, star), Some(true));
    }

    // 8. "Rescan Missing" + "Relink File…" buttons on a moved audio file.
    let moved_wav = d.root_dir().join("folder-track-moved.wav");
    std::fs::rename(&second_wav, &moved_wav).unwrap();
    click(d, "Rescan Missing");
    wait_visible(d, "[MISSING] folder-track —");
    click_containing(d, "[MISSING] folder-track —");
    wait_visible(d, "Relink File…");
    d.click_relink_and_select(Some(moved_wav))
        .expect("Relink File… flow");
    wait_visible(d, "Track file relinked cleanly.");

    // 9. Set a comfortable range so personal fit & suggested key appear, then test
    //    "Re-analyse (Full Mix)", "Re-analyse (Isolated)", Low/High jump, and
    //    "Practice in Suggested Key".
    click(d, "Profile & Range");
    type_text(d, "Low note", "C3");
    type_text(d, "High note", "G4");
    click(d, "Save Comfortable Range");
    click(d, "Library");

    click_containing(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    click(d, "Re-analyse (Full Mix)");
    wait_visible(d, "Analysis Queue (0 active/pending");
    click(d, "Re-analyse (Isolated)");
    wait_visible(d, "Analysis Queue (0 active/pending");

    if let Some(low_btn) = d
        .elements()
        .into_iter()
        .find(|e| e.name.starts_with("Low ") && e.name.contains("🔊"))
    {
        click(d, &low_btn.name);
        wait_visible(d, "▶ Play (Space)");
        click(d, "Library");
        click_containing(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    }
    if let Some(high_btn) = d
        .elements()
        .into_iter()
        .find(|e| e.name.starts_with("High ") && e.name.contains("🔊"))
    {
        click(d, &high_btn.name);
        wait_visible(d, "▶ Play (Space)");
        click(d, "Library");
        click_containing(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    }
    if has_visible(d, "Practice in Suggested Key") {
        click(d, "Practice in Suggested Key");
        wait_visible(d, "▶ Play (Space)");
        click(d, "Library");
    }

    // 10. "Delete Track Data" asks, then removes the selected track from the catalogue
    // (Plan 30) and from the queue, which lists its title (Plan 40).
    let listed = |d: &dyn ButtonTestDriver, name| d.elements().iter().any(|e| e.name == name);
    if !listed(d, "Done") {
        click_containing(d, "Analysis Queue (");
        wait_visible(d, "Done");
    }
    assert!(listed(d, "folder-track"), "[{}]", d.frontend());
    click_containing(d, "folder-track —");
    click(d, "Delete Track Data");
    wait_visible(d, "Delete the data for \"folder-track\"?");
    d.pump_frame();
    assert_eq!(d.evidence().unwrap().tracks, 3);
    click(d, "Keep Track");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Track"));
    assert_eq!(d.evidence().unwrap().tracks, 3);

    click(d, "Delete Track Data");
    wait_visible(d, "Keep Track");
    d.pump_frame();
    click(d, "Delete Track");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Track"));
    assert_eq!(d.evidence().unwrap().tracks, 2);
    assert!(listed(d, "Done"), "the other tracks' jobs stay");
    assert!(!listed(d, "folder-track"), "[{}]", d.frontend());
}

fn is_enabled(d: &dyn ButtonTestDriver, name: &str) -> bool {
    let elements = d.elements();
    let found = elements.iter().find(|e| e.name == name);
    found.unwrap_or_else(|| panic!("no {name:?}")).enabled
}

/// Reading one file thousands of times keeps the scan going until it is stopped, while
/// listing only one track. Were the scan to end first, the button would be disabled and
/// the click would fail.
fn scenario_stop_import(d: &mut dyn ButtonTestDriver) {
    assert!(!is_enabled(d, "Stop Import"));
    let fixture = d.fixture_path();
    d.click_add_files_and_select(Some(vec![fixture.clone(); 20_000]))
        .expect("Add Files… flow");
    wait_visible(d, "tracks added so far: 1");
    click(d, "Stop Import");
    wait_visible(d, "Import stopped. Imported 1 tracks");
    assert!(!is_enabled(d, "Stop Import"));
    assert_eq!(d.evidence().unwrap().tracks, 1);

    // Importing works again afterwards.
    d.click_add_files_and_select(Some(vec![fixture]))
        .expect("Add Files… flow");
    wait_visible(d, "Imported 0 tracks (1 unchanged");
}

/// After an update that separates vocals another way, a full mix is offered again and an
/// isolated vocal is not. Nothing is analysed until the button is clicked (Plan 20).
fn scenario_analyse_earlier_tracks_again(d: &mut dyn ButtonTestDriver) {
    click(d, "Isolated Vocal");
    click(d, "Create Demo Warmup Track");
    wait_visible(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    wait_visible(d, "Analysis Queue (0 active/pending");
    click(d, "Full Mix");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "ui-guide —");
    wait_visible(d, "Analysis Queue (0 active/pending");
    assert!(!has_visible(d, "Analyse Again"));
    assert!(!has_visible(d, "earlier analysis"));

    std::fs::write(d.root_dir().join(NEWER_APP_MARKER), "").unwrap();
    d.act(&Action::Restart).unwrap();
    wait_visible(d, "1 track was analysed by an earlier version of the app.");
    let marked = |d: &dyn ButtonTestDriver| -> Vec<String> {
        let names = d.elements().into_iter().map(|e| e.name);
        names.filter(|n| n.contains("earlier analysis")).collect()
    };
    assert_eq!(marked(d).len(), 1);
    assert!(marked(d)[0].starts_with("ui-guide —"));
    assert!(!has_visible(d, "Analysis Queue ("), "nothing was queued");
    click_containing(d, "Demo_Vocal_Warmup_A3_to_D4 —");
    assert!(!has_visible(
        d,
        "An earlier version of the app analysed this track."
    ));
    click_containing(d, "ui-guide —");
    wait_visible(d, "An earlier version of the app analysed this track.");

    click(d, "Analyse Again");
    wait_visible(d, "Queued 1 track to be analysed again.");
    wait_visible(d, "Analysis Queue (0 active/pending");
    assert!(!has_visible(d, "Analyse Again"));
    assert!(marked(d).is_empty());
    d.act(&Action::Restart).unwrap();
    wait_visible(d, "ui-guide —");
    assert!(marked(d).is_empty(), "the new analysis was saved");
}

fn scenario_practice_transport_and_mix_buttons(d: &mut dyn ButtonTestDriver) {
    // Import in Full Mix mode so separated stems are available and "Reduced Vocal" is enabled.
    click(d, "Full Mix");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    click_containing(d, "ui-guide —");
    click(d, "▶ Start Practice");
    wait_visible(d, "▶ Play (Space)");

    // 1. Play, Pause, Restart Phrase.
    click(d, "▶ Play (Space)");
    wait_visible(d, "⏸ Pause (Space)");
    assert!(d.evidence().unwrap().playing);
    click(d, "↺ Restart Phrase (R)");
    wait_visible(d, "⏸ Pause (Space)");
    click(d, "⏸ Pause (Space)");
    wait_visible(d, "▶ Play (Space)");
    assert!(!d.evidence().unwrap().playing);

    // 2. Loop A–B toggle and "Clear Loop".
    d.act(&Action::DragOverview { from: 0.2, to: 0.8 }).unwrap();
    wait_visible(d, "Loop A–B: ON");
    click(d, "Loop A–B: ON");
    wait_visible(d, "Loop A–B: OFF");
    click(d, "Loop A–B: OFF");
    wait_visible(d, "Loop A–B: ON");
    click(d, "Clear Loop");
    wait_visible(d, "Loop A–B: OFF");

    // 3. "2s Count-In" checkbox.
    assert_eq!(is_checked(d, "2s Count-In"), Some(true));
    click(d, "2s Count-In");
    assert_eq!(is_checked(d, "2s Count-In"), Some(false));
    click(d, "2s Count-In");
    assert_eq!(is_checked(d, "2s Count-In"), Some(true));

    // 4. Key shift buttons "+", "−", and "0".
    click(d, "+");
    wait_visible(d, "Key: +1 st");
    click(d, "+");
    wait_visible(d, "Key: +2 st");
    click(d, "−");
    wait_visible(d, "Key: +1 st");
    click(d, "0");
    wait_visible(d, "Key: +0 st");

    // 4b. Playback speed "Slower"/"Faster" and "Progressive Tempo" (Plan 8).
    wait_visible(d, "Speed: 100%");
    click(d, "Slower");
    wait_visible(d, "Speed: 95%");
    click(d, "Faster");
    wait_visible(d, "Speed: 100%");
    assert_eq!(is_checked(d, "Progressive Tempo"), Some(false));
    click(d, "Progressive Tempo");
    assert_eq!(is_checked(d, "Progressive Tempo"), Some(true));
    wait_visible(d, "Speed: 70%");
    click(d, "Progressive Tempo");
    assert_eq!(is_checked(d, "Progressive Tempo"), Some(false));
    wait_visible(d, "Speed: 70%");
    for _ in 0..6 {
        click(d, "Faster");
    }
    wait_visible(d, "Speed: 100%");

    // 5. Practice mode buttons: "Listen", "Reduced Vocal" (enabled with stems!), "Sing Along".
    click(d, "Listen");
    assert_eq!(is_checked(d, "Listen"), Some(true));
    click(d, "Reduced Vocal");
    assert_eq!(is_checked(d, "Reduced Vocal"), Some(true));
    click(d, "Sing Along");
    assert_eq!(is_checked(d, "Sing Along"), Some(true));

    // 6. Utility checkboxes: "Lock Pitch Scale", "Vibrato Contour", and "Save Loop / Key".
    click(d, "Lock Pitch Scale");
    assert_eq!(is_checked(d, "Lock Pitch Scale"), Some(true));
    click(d, "Lock Pitch Scale");
    assert_eq!(is_checked(d, "Lock Pitch Scale"), Some(false));

    click(d, "Vibrato Contour");
    assert_eq!(is_checked(d, "Vibrato Contour"), Some(true));
    click(d, "Vibrato Contour");
    assert_eq!(is_checked(d, "Vibrato Contour"), Some(false));

    click(d, "Save Loop / Key");
    assert_eq!(d.evidence().unwrap().presets, 1);

    // 7. Practice-screen "Retry Mic" button on mic denial.
    d.act(&Action::DenyMicrophone).unwrap();
    wait_visible(d, "Retry Mic");
    click(d, "Retry Mic");
    wait_visible(d, "MIC LIVE");
}

fn scenario_melody_editor_and_reanalysis_modal_buttons(d: &mut dyn ButtonTestDriver) {
    // Import in Full Mix mode so "Audition Estimated Vocal Only" is also present.
    click(d, "Full Mix");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    click_containing(d, "ui-guide —");
    click(d, "▶ Start Practice");
    wait_visible(d, "▶ Play (Space)");

    // Open Melody Editor
    click(d, "Edit Melody (ANA-04)");
    wait_visible(d, "Melody Editor (ANA-04)");

    // 1. "Audition Estimated Vocal Only" checkbox (present when stems exist).
    click(d, "Audition Estimated Vocal Only");
    assert_eq!(is_checked(d, "Audition Estimated Vocal Only"), Some(true));
    click(d, "Audition Estimated Vocal Only");
    assert_eq!(is_checked(d, "Audition Estimated Vocal Only"), Some(false));

    // 2. "Insert Note at Playhead (A3, 1.0s)" + note edit buttons.
    click(d, "Insert Note at Playhead (A3, 1.0s)");
    wait_visible(d, "Selected Note #");
    click(d, "Pitch +1 st");
    click(d, "Pitch −1 st");
    click(d, "Start −0.1s");
    click(d, "End +0.1s");
    click(d, "Approve Reliable");
    click(d, "Mark Accompaniment");
    wait_visible(d, "Include Target");
    click(d, "Include Target");
    wait_visible(d, "Mark Accompaniment");

    // 3. "Undo", "Redo", "Reset to Auto".
    click(d, "Undo");
    click(d, "Redo");
    click(d, "Reset to Auto");

    // 4. Insert + "Delete Note".
    click(d, "Insert Note at Playhead (A3, 1.0s)");
    wait_visible(d, "Delete Note");
    click(d, "Delete Note");

    // 5. MIDI import with a choice of parts, alignment and export.
    let choose = |button: &str, file: &str| Action::ChooseFile {
        button: button.into(),
        file: file.into(),
    };
    d.act(&choose("Import MIDI…", "ui-melody.mid")).unwrap();
    click(d, "Use part 2: Bass (1 note, C2–C2)");
    wait_visible(d, "C2 @ 00:00");
    click(d, "Start Melody at Playhead");
    d.act(&choose("Export MIDI…", "ui-buttons.mid")).unwrap();
    wait_visible(d, "Exported 1 note to ui-buttons.mid");
    assert!(d.root_dir().join("ui-buttons.mid").is_file());
    click(d, "Reset to Auto");

    // 6. Select Note #1, approve it, and "Save Revision".
    click_containing(d, "Note #1 ");
    click(d, "Approve Reliable");
    click(d, "Save Revision");
    assert!(d.evidence().unwrap().approved_notes >= 1);

    // 7. Close Melody Editor, record an attempt, then test "Reopen" and "Delete", which
    // asks first (Plan 36).
    click(d, "Edit Melody (ANA-04)");
    click(d, "2s Count-In");
    click(d, "▶ Play (Space)");
    d.act(&Action::Sing).unwrap();
    click(d, "⏸ Pause (Space)");
    wait_visible(d, "Overall:");
    wait_visible(d, "Timing:");
    assert_eq!(d.evidence().unwrap().attempts, 1);
    click(d, "Reopen");
    wait_visible(d, "Overall:");
    click(d, "Delete");
    wait_visible(d, "Delete attempt #1 (Overall ");
    assert_eq!(d.evidence().unwrap().attempts, 1);
    click(d, "Keep Attempt");
    assert!(!has_visible(d, "Delete attempt #1"));
    assert_eq!(d.evidence().unwrap().attempts, 1);
    click(d, "Delete");
    click(d, "Delete Attempt");
    assert!(!has_visible(d, "Delete attempt #1"));
    assert_eq!(d.evidence().unwrap().attempts, 0);

    // 8. Reanalysis review modal buttons: "Cancel (Keep Existing)" and "Replace All with New Automatic".
    click(d, "Library");
    click(d, "Re-analyse (Isolated)");
    wait_visible(d, "Cancel (Keep Existing)");
    d.pump_frame();
    click(d, "Cancel (Keep Existing)");
    assert_eq!(d.evidence().unwrap().pending_reviews, 0);
    assert!(d.evidence().unwrap().approved_notes >= 1);

    click(d, "Re-analyse (Isolated)");
    wait_visible(d, "Replace All with New Automatic");
    d.pump_frame();
    click(d, "Replace All with New Automatic");
    assert_eq!(d.evidence().unwrap().pending_reviews, 0);

    // 9. Edits that are not saved are asked about too, and "Keep My Edits + Merge New
    // Regions" keeps them.
    assert_eq!(d.evidence().unwrap().approved_notes, 0);
    click(d, "Practice");
    click(d, "Edit Melody (ANA-04)");
    click(d, "Insert Note at Playhead (A3, 1.0s)");
    click(d, "Edit Melody (ANA-04)");
    click(d, "Library");
    click(d, "Re-analyse (Isolated)");
    wait_visible(d, "Keep My Edits + Merge New Regions");
    d.pump_frame();
    click(d, "Keep My Edits + Merge New Regions");
    assert_eq!(d.evidence().unwrap().pending_reviews, 0);
    assert_eq!(d.evidence().unwrap().approved_notes, 1);

    // 10. Opening a track asks about unsaved edits: "Keep Editing", "Discard Edits" and
    // "Save Edits". The edit here removes the one approved note.
    let reset_and_open = |d: &mut dyn ButtonTestDriver| {
        click(d, "Practice");
        click(d, "Edit Melody (ANA-04)");
        click(d, "Reset to Auto");
        click(d, "Edit Melody (ANA-04)");
        click(d, "Library");
        click(d, "▶ Start Practice");
        wait_visible(d, "Keep Editing");
        d.pump_frame();
    };
    reset_and_open(d);
    if d.frontend() == "gpui" {
        // Its backdrop covers everything else, so a click there must not get through.
        click(d, "Profile & Range");
        d.pump_frame();
        assert!(has_visible(d, "▶ Start Practice"), "still in the library");
    }
    click(d, "Keep Editing");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Editing"));
    assert!(has_visible(d, "▶ Start Practice"), "still in the library");

    click(d, "▶ Start Practice");
    wait_visible(d, "Discard Edits");
    d.pump_frame();
    click(d, "Discard Edits");
    wait_visible(d, "▶ Play (Space)");
    assert_eq!(d.evidence().unwrap().approved_notes, 1);

    reset_and_open(d);
    click(d, "Save Edits");
    wait_visible(d, "▶ Play (Space)");
    assert_eq!(d.evidence().unwrap().approved_notes, 0);

    // 11. A deleted note stays deleted when the track is analysed again (Plan 26).
    click(d, "Edit Melody (ANA-04)");
    click_containing(d, "Note #1 ");
    click(d, "Delete Note");
    assert!(!has_visible(d, "Note #1 "));
    click(d, "Edit Melody (ANA-04)");
    click(d, "Library");
    click(d, "Re-analyse (Isolated)");
    wait_visible(d, "Merging leaves out 1 new note where you removed some.");
    d.pump_frame();
    click(d, "Keep My Edits + Merge New Regions");
    assert_eq!(d.evidence().unwrap().pending_reviews, 0);
    click(d, "Practice");
    click(d, "Edit Melody (ANA-04)");
    wait_visible(d, "Insert Note at Playhead (A3, 1.0s)");
    assert!(!has_visible(d, "Note #1 "), "the note came back");

    // 12. Deleting the open track asks about unsaved edits, and saving is no answer to it
    // (Plan 29). It plays on until it is deleted, and cannot be started again (Plan 34).
    click(d, "Insert Note at Playhead (A3, 1.0s)");
    click(d, "Edit Melody (ANA-04)");
    click(d, "▶ Play (Space)");
    wait_visible(d, "⏸ Pause (Space)");
    click(d, "Library");
    let tracks = d.evidence().unwrap().tracks;
    click(d, "Delete Track Data");
    wait_visible(d, "Melody edits that are not saved go too.");
    d.pump_frame();
    assert!(!has_visible(d, "Save Edits"));
    click(d, "Keep Track");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Track"));
    assert_eq!(d.evidence().unwrap().tracks, tracks);
    assert!(d.evidence().unwrap().playing);

    click(d, "Delete Track Data");
    wait_visible(d, "Keep Track");
    d.pump_frame();
    click(d, "Delete Track");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Track"));
    assert_eq!(d.evidence().unwrap().tracks, tracks - 1);
    d.pump_frame();
    assert!(!d.evidence().unwrap().playing, "[{}]", d.frontend());
    click(d, "Practice");
    wait_visible(d, "No Track Loaded");
    d.act(&Action::Key("Space".into())).unwrap();
    d.pump_frame();
    d.pump_frame();
    assert!(!d.evidence().unwrap().playing, "[{}]", d.frontend());
}

/// Whether macOS would be told to wait if it asked the app to quit now (Plan 25).
fn assert_quit_waits(d: &dyn ButtonTestDriver, waits: bool) {
    #[cfg(target_os = "macos")]
    assert_eq!(
        rusty_voice_desktop::macos_quit::asks(),
        waits,
        "{}",
        d.frontend()
    );
    #[cfg(not(target_os = "macos"))]
    let _ = (d, waits);
}

/// The window's close button asks about unsaved melody edits (Plan 24).
fn scenario_closing_with_unsaved_edits(d: &mut dyn ButtonTestDriver) {
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    click_containing(d, "ui-guide —");
    let approve = |d: &mut dyn ButtonTestDriver| {
        click(d, "▶ Start Practice");
        wait_visible(d, "▶ Play (Space)");
        click(d, "Edit Melody (ANA-04)");
        click(d, "Insert Note at Playhead (A3, 1.0s)");
        click(d, "Approve Reliable");
        assert_eq!(d.evidence().unwrap().approved_notes, 0, "not saved");
        assert_quit_waits(d, true);
    };
    assert_quit_waits(d, false);
    approve(d);

    d.close_window();
    wait_visible(d, "before closing the app?");
    assert!(!d.window_closed());
    click(d, "Keep Editing");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Editing"));
    assert!(!d.window_closed());

    d.close_minimised_window();
    wait_visible(d, "before closing the app?");
    click(d, "Discard Edits");
    d.pump_frame();
    d.pump_frame();
    assert!(d.window_closed());
    assert_quit_waits(d, false);

    d.act(&Action::Restart).unwrap();
    assert_eq!(d.evidence().unwrap().approved_notes, 0);
    wait_visible(d, "ui-guide —");
    click_containing(d, "ui-guide —");
    approve(d);
    d.close_window();
    wait_visible(d, "Save Edits");
    click(d, "Save Edits");
    d.pump_frame();
    d.pump_frame();
    assert!(d.window_closed());

    // With nothing unsaved, it closes at once.
    d.act(&Action::Restart).unwrap();
    assert_eq!(d.evidence().unwrap().approved_notes, 1);
    d.close_window();
    assert!(d.window_closed());
}

fn scenario_profile_and_range_all_buttons(d: &mut dyn ButtonTestDriver) {
    click(d, "Profile & Range");
    wait_visible(d, "Singer Profiles & Vocal Range");

    // 1. "Add Profile" and "Delete Active Profile", which asks first (Plan 31).
    type_text(d, "New singer name", "Alto Tester");
    click(d, "Add Profile");
    wait_visible(d, "Delete Active Profile");
    click(d, "Delete Active Profile");
    wait_visible(d, "Delete the profile \"Alto Tester\"?");
    d.pump_frame();
    click(d, "Keep Profile");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Profile"));
    click(d, "Delete Active Profile");
    wait_visible(d, "Keep Profile");
    d.pump_frame();
    click(d, "Delete Profile");
    d.pump_frame();
    assert!(!has_visible(d, "Keep Profile"));
    assert!(
        !has_visible(d, "Delete Active Profile"),
        "[{}] Delete Active Profile should hide when only 1 profile remains",
        d.frontend()
    );

    // 2. "Save Comfortable Range" and "Clear Range (Skip Profiling)".
    type_text(d, "Low note", "A2");
    type_text(d, "High note", "E4");
    click(d, "Save Comfortable Range");
    assert_eq!(d.evidence().unwrap().range, Some((45.0, 64.0)));

    click(d, "Clear Range (Skip Profiling)");
    assert_eq!(d.evidence().unwrap().range, None);

    // 3. Guided Microphone Range Exercise buttons:
    //    "Start Guided Exercise", "🔊 Replay Reference Note",
    //    "Skip / Switch Direction", "Stop Exercise".
    type_text(d, "Easy starting note", "A3");
    click(d, "Start Guided Exercise");
    wait_visible(d, "🔊 Replay Reference Note");
    click(d, "🔊 Replay Reference Note");
    click(d, "Skip / Switch Direction");
    click(d, "Stop Exercise");
    wait_visible(d, "Start Guided Exercise");

    // 4. Another singer is not left with the last one's exercise (Plan 38).
    click(d, "Start Guided Exercise");
    wait_visible(d, "Stop Exercise");
    type_text(d, "New singer name", "Second Tester");
    click(d, "Add Profile");
    wait_visible(d, "Start Guided Exercise");
    assert!(!has_visible(d, "Stop Exercise"));
}

fn scenario_audio_and_privacy_all_buttons(d: &mut dyn ButtonTestDriver) {
    // Import one track first so "Delete All Local Data…" has real persisted data to test.
    click(d, "Isolated Vocal");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    assert_eq!(d.evidence().unwrap().tracks, 1);

    click(d, "Audio & Privacy");
    wait_visible(d, "Audio Setup, Timing Calibration & Privacy");

    // 1. "Refresh Devices" and "🔊 Play Test Tone (440 Hz)".
    click(d, "Refresh Devices");
    click(d, "🔊 Play Test Tone (440 Hz)");

    // 2. "Retry Microphone Access" when microphone is denied.
    d.act(&Action::DenyMicrophone).unwrap();
    wait_visible(d, "Retry Microphone Access");
    click(d, "Retry Microphone Access");
    wait_visible(d, "MIC LIVE");

    // 3. "Run Automatic Loopback Calibration".
    click(d, "Run Automatic Loopback Calibration");
    wait_visible(d, "Playing calibration chirp");

    // 4. Opt-in Headphone Monitoring checkbox (toggle ON and OFF).
    let mon_label = "Opt-in Headphone Monitoring (use headphones only to avoid feedback)";
    assert!(!d.evidence().unwrap().monitoring);
    click(d, mon_label);
    d.pump_frame();
    assert!(d.evidence().unwrap().monitoring);
    click(d, mon_label);
    d.pump_frame();
    assert!(!d.evidence().unwrap().monitoring);

    // 5. "Test Device-Loss Safety (AUD-04)" + "Dismiss".
    click(d, "Test Device-Loss Safety (AUD-04)");
    wait_visible(d, "Audio Route Interrupted:");
    click(d, "Dismiss");

    // 6. "Clear Disposable Cache" and "Export Redacted Diagnostics".
    click(d, "Clear Disposable Cache");
    wait_visible(d, "Cleared ");
    click(d, "Export Redacted Diagnostics");
    wait_visible(d, "path_redacted");

    // 7. "Record Takes" switch; the shared journey covers the takes themselves.
    assert_eq!(is_checked(d, "Record Takes"), Some(false));
    click(d, "Record Takes");
    assert_eq!(is_checked(d, "Record Takes"), Some(true));
    click(d, "Record Takes");
    assert_eq!(is_checked(d, "Record Takes"), Some(false));

    // 8. "Delete All Local Data…" -> "Cancel" preserves data; "Yes, Delete All" deletes it,
    //    and leaves one new singer who can practise and save at once (Plan 39).
    click(d, "Profile & Range");
    type_text(d, "New singer name", "Second Tester");
    click(d, "Add Profile");
    click(d, "Save Comfortable Range");
    wait_visible(d, "Delete Active Profile");
    assert!(!has_visible(d, "Not set (library"));
    click(d, "Audio & Privacy");
    click(d, "Delete All Local Data…");
    wait_visible(d, "Yes, Delete All");
    click(d, "Cancel");
    wait_visible(d, "Delete All Local Data…");
    assert_eq!(d.evidence().unwrap().tracks, 1);

    click(d, "Delete All Local Data…");
    wait_visible(d, "Yes, Delete All");
    click(d, "Yes, Delete All");
    assert_eq!(d.evidence().unwrap().tracks, 0);

    click(d, "Profile & Range");
    wait_visible(d, "Not set (library");
    assert!(!has_visible(d, "Delete Active Profile"));
    click(d, "Library");
    wait_visible(d, "Tracks (0)");
    assert!(!has_visible(d, "Analysis Queue ("), "[{}]", d.frontend());
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "ui-guide —");
    wait_visible(d, "Analysis Queue (0 active/pending");
    click_containing(d, "ui-guide —");
    click(d, "▶ Start Practice");
    wait_visible(d, "▶ Play (Space)");
    click(d, "Save Loop / Key");
    assert_eq!(d.evidence().unwrap().presets, 1);
}

/// A damaged attempt and preset (Plan 37). As with a lost device, the fault comes from
/// outside the app: its library file is changed behind its back, and it is started again.
fn scenario_damaged_attempt_and_preset(d: &mut dyn ButtonTestDriver) {
    let open = |d: &mut dyn ButtonTestDriver| {
        click_containing(d, "ui-guide —");
        click(d, "▶ Start Practice");
        wait_visible(d, "▶ Play (Space)");
    };
    let sing = |d: &mut dyn ButtonTestDriver| {
        click(d, "▶ Play (Space)");
        d.act(&Action::Sing).unwrap();
        click(d, "⏸ Pause (Space)");
        wait_visible(d, "#1: Overall ");
    };
    click(d, "Isolated Vocal");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    open(d);
    click_containing(d, "Note #1 ");
    click(d, "Edit Melody (ANA-04)");
    click(d, "Approve Reliable");
    click(d, "Save Revision");
    click(d, "Edit Melody (ANA-04)");
    sing(d);
    click(d, "Save Loop / Key");
    assert!(!has_visible(d, "Could not read"));

    let disk = rusqlite::Connection::open(d.root_dir().join("library.sqlite")).unwrap();
    for table in ["attempts", "practice_presets"] {
        let sql = format!("UPDATE {table} SET semitone_shift = 'damaged'");
        assert_eq!(disk.execute(&sql, []).unwrap(), 1);
    }
    drop(disk);
    d.act(&Action::Restart).unwrap();
    wait_visible(d, "ui-guide —");
    open(d);
    wait_visible(d, "Could not read 1 saved attempt for this track.");
    wait_visible(d, "Could not read 1 saved preset for this track.");
    assert!(!has_visible(d, "#1: Overall "));

    // Practice goes on, and the notice stays beside what can be read.
    sing(d);
    wait_visible(d, "Could not read 1 saved attempt for this track.");

    // They can be deleted, which asks first (Plan 41).
    for (ask, question, keep, delete, notice) in [
        (
            "Delete Unreadable Attempts",
            "Delete 1 saved attempt that could not be read",
            "Keep Attempts",
            "Delete Attempts",
            "Could not read 1 saved attempt for this track.",
        ),
        (
            "Delete Unreadable Presets",
            "Delete 1 saved preset that could not be read",
            "Keep Presets",
            "Delete Presets",
            "Could not read 1 saved preset for this track.",
        ),
    ] {
        click(d, ask);
        wait_visible(d, question);
        d.pump_frame();
        click(d, keep);
        d.pump_frame();
        assert!(!has_visible(d, question));
        assert!(has_visible(d, notice));

        click(d, ask);
        wait_visible(d, question);
        d.pump_frame();
        click(d, delete);
        d.pump_frame();
        assert!(!has_visible(d, question));
        assert!(!has_visible(d, notice), "[{}] {notice}", d.frontend());
        assert!(!has_visible(d, ask), "[{}] {ask}", d.frontend());
    }
    wait_visible(d, "#1: Overall ");
}

/// A saved melody that cannot be read (Plan 43), damaged as in
/// [`scenario_damaged_attempt_and_preset`].
fn scenario_unreadable_melody(d: &mut dyn ButtonTestDriver) {
    click(d, "Isolated Vocal");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    click_containing(d, "ui-guide —");
    click(d, "▶ Start Practice");
    wait_visible(d, "▶ Play (Space)");
    click_containing(d, "Note #1 ");
    click(d, "Edit Melody (ANA-04)");
    click(d, "Approve Reliable");
    click(d, "Save Revision");

    let disk = rusqlite::Connection::open(d.root_dir().join("library.sqlite")).unwrap();
    let sql = "UPDATE melody_revisions SET notes_json = 'damaged' WHERE user_modified = 1";
    assert_eq!(disk.execute(sql, []).unwrap(), 1);
    drop(disk);
    d.act(&Action::Restart).unwrap();
    wait_visible(d, "ui-guide —");
    click_containing(d, "ui-guide —");

    let question = "The saved melody of \"ui-guide\" could not be read";
    for answer in ["Cancel (Keep Existing)", "Replace All with New Automatic"] {
        click(d, "Re-analyse (Isolated)");
        wait_visible(d, question);
        d.pump_frame();
        assert!(!has_visible(d, "Keep My Edits + Merge New Regions"));
        click(d, answer);
        d.pump_frame();
        assert!(!has_visible(d, question), "[{}] {answer}", d.frontend());
    }
    assert_eq!(d.evidence().unwrap().pending_reviews, 0);
    click(d, "▶ Start Practice");
    wait_visible(d, "▶ Play (Space)");
    click_containing(d, "Note #1 ");
}

/// The earlier analysis of a corrected melody cannot be read, and then nor can the melody
/// saved with it (Plans 47 and 48), damaged as in [`scenario_damaged_attempt_and_preset`].
fn scenario_unreadable_analysis(d: &mut dyn ButtonTestDriver) {
    click(d, "Isolated Vocal");
    d.act(&Action::DropFixture).unwrap();
    wait_visible(d, "Analysis Queue (0 active/pending");
    click_containing(d, "ui-guide —");
    click(d, "▶ Start Practice");
    wait_visible(d, "▶ Play (Space)");
    click_containing(d, "Note #1 ");
    click(d, "Edit Melody (ANA-04)");
    let reason = "This melody cannot be reset";
    assert!(is_enabled(d, "Reset to Auto"));
    assert!(!has_visible(d, reason));
    click(d, "Approve Reliable");
    click(d, "Save Revision");

    let damage_and_open = |d: &mut dyn ButtonTestDriver, sql: &str| {
        let disk = rusqlite::Connection::open(d.root_dir().join("library.sqlite")).unwrap();
        assert_eq!(disk.execute(sql, []).unwrap(), 1);
        drop(disk);
        d.act(&Action::Restart).unwrap();
        wait_visible(d, "ui-guide —");
        click_containing(d, "ui-guide —");
        click(d, "▶ Start Practice");
        wait_visible(d, "▶ Play (Space)");
        if !has_visible(d, "Melody Editor (ANA-04)") {
            click(d, "Edit Melody (ANA-04)");
        }
    };
    // The first melody still has what the analysis found.
    damage_and_open(d, "UPDATE analyses SET result_json = 'damaged'");
    assert!(is_enabled(d, "Reset to Auto"), "[{}]", d.frontend());
    assert!(!has_visible(d, reason));

    let sql = "UPDATE melody_revisions SET notes_json = 'damaged' WHERE rowid = 1";
    damage_and_open(d, sql);
    wait_visible(d, reason);
    assert!(!is_enabled(d, "Reset to Auto"), "[{}]", d.frontend());
    assert_eq!(d.evidence().unwrap().approved_notes, 1);

    // A new analysis can be gone back to.
    click(d, "Library");
    click(d, "Re-analyse (Isolated)");
    wait_visible(d, "Keep My Edits + Merge New Regions");
    d.pump_frame();
    click(d, "Keep My Edits + Merge New Regions");
    click(d, "Practice");
    wait_visible(d, "Melody Editor (ANA-04)");
    assert!(is_enabled(d, "Reset to Auto"), "[{}]", d.frontend());
    assert!(!has_visible(d, reason));
}

fn with_egui(f: impl FnOnce(&mut dyn ButtonTestDriver)) {
    let dir = tempfile::tempdir().unwrap();
    let mut driver = EguiDriver::new(dir.path()).unwrap();
    f(&mut driver);
}

#[test]
fn egui_top_nav_and_global_banners() {
    with_egui(scenario_top_nav_and_global_banners);
}

#[test]
fn egui_library_all_buttons() {
    with_egui(scenario_library_all_buttons);
}

#[test]
fn egui_stop_import() {
    with_egui(scenario_stop_import);
}

#[test]
fn egui_analyse_earlier_tracks_again() {
    with_egui(scenario_analyse_earlier_tracks_again);
}

#[test]
fn egui_practice_transport_and_mix_buttons() {
    with_egui(scenario_practice_transport_and_mix_buttons);
}

#[test]
fn egui_practice_melody_editor_and_reanalysis_modal_buttons() {
    with_egui(scenario_melody_editor_and_reanalysis_modal_buttons);
}

#[test]
fn egui_closing_with_unsaved_edits() {
    with_egui(scenario_closing_with_unsaved_edits);
}

#[test]
fn egui_damaged_attempt_and_preset() {
    with_egui(scenario_damaged_attempt_and_preset);
}

#[test]
fn egui_unreadable_melody() {
    with_egui(scenario_unreadable_melody);
}

#[test]
fn egui_unreadable_analysis() {
    with_egui(scenario_unreadable_analysis);
}

#[test]
fn egui_profile_and_range_all_buttons() {
    with_egui(scenario_profile_and_range_all_buttons);
}

#[test]
fn egui_audio_and_privacy_all_buttons() {
    with_egui(scenario_audio_and_privacy_all_buttons);
}

#[cfg(feature = "gpui")]
mod gpui_buttons {
    use super::*;

    fn with_gpui(f: impl FnOnce(&mut dyn ButtonTestDriver)) {
        let dir = tempfile::tempdir().unwrap();
        let mut driver = GpuiDriver::new(dir.path()).unwrap();
        f(&mut driver);
    }

    #[test]
    fn gpui_top_nav_and_global_banners() {
        with_gpui(scenario_top_nav_and_global_banners);
    }

    #[test]
    fn gpui_library_all_buttons() {
        with_gpui(scenario_library_all_buttons);
    }

    #[test]
    fn gpui_stop_import() {
        with_gpui(scenario_stop_import);
    }

    #[test]
    fn gpui_analyse_earlier_tracks_again() {
        with_gpui(scenario_analyse_earlier_tracks_again);
    }

    #[test]
    fn gpui_practice_transport_and_mix_buttons() {
        with_gpui(scenario_practice_transport_and_mix_buttons);
    }

    #[test]
    fn gpui_practice_melody_editor_and_reanalysis_modal_buttons() {
        with_gpui(scenario_melody_editor_and_reanalysis_modal_buttons);
    }

    #[test]
    fn gpui_closing_with_unsaved_edits() {
        with_gpui(scenario_closing_with_unsaved_edits);
    }

    #[test]
    fn gpui_damaged_attempt_and_preset() {
        with_gpui(scenario_damaged_attempt_and_preset);
    }

    #[test]
    fn gpui_unreadable_melody() {
        with_gpui(scenario_unreadable_melody);
    }

    #[test]
    fn gpui_unreadable_analysis() {
        with_gpui(scenario_unreadable_analysis);
    }

    #[test]
    fn gpui_profile_and_range_all_buttons() {
        with_gpui(scenario_profile_and_range_all_buttons);
    }

    #[test]
    fn gpui_audio_and_privacy_all_buttons() {
        with_gpui(scenario_audio_and_privacy_all_buttons);
    }
}
