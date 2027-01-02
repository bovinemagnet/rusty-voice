# Native checklist

A list to work through by hand, in the real app with real audio devices. It covers Plans 15–25, which have been tested almost entirely without a window, using simulated audio. This page is a procedure, not evidence: nothing here has been tried until a dated result is added under [Results](#results).

It does not cover release gates such as measured latency, installers or the hardware matrix. Those are in the [packaging guide](../../packaging/README.md).

## Before you start

**The app has no option for a separate data folder, so a plain start uses your real library.** Use a test library instead. The app reads your music files and never changes them.

Build once, then start the program directly. Do not start it with `cargo run`, which would look for its own files in the test folder too.

```sh
cargo build --release --locked -p rusty-voice-desktop --features gpui
mkdir -p "$HOME/rusty-voice-check"

# macOS. The library is in rusty-voice-check/Library/Application Support/rusty-voice
HOME="$HOME/rusty-voice-check" ./target/release/rusty-voice --egui

# Linux. The library is in rusty-voice-check/rusty-voice
XDG_DATA_HOME="$HOME/rusty-voice-check" ./target/release/rusty-voice --egui
```

On Windows this folder cannot be changed. Close the app and rename `%LOCALAPPDATA%\rusty-voice` first, and put it back afterwards.

At the first start, check that `library.sqlite` has appeared under `rusty-voice-check`, that the library is empty, and that no error about storage is shown. Otherwise stop: the app may be using your real library.

On macOS, the folder was checked with a small program that opens the library as the app does, not with the app itself. The Linux and Windows steps have not been tried.

You need:

- a folder with several hundred songs, and if possible one on a network or slow drive;
- a microphone and speakers for the calibration, and a second output device;
- a full song in which the app finds a melody.

Repeat sections 1, 2, 5, 6, 7 and 9 with `--gpui`. To try large labels, use your system's display scaling. To try a screen reader, use VoiceOver, Narrator or Orca.

Mark each line pass, fail or not tried. A step that could not be done is not a pass.

## 1. Import a large folder (Plans 16 and 17)

| # | Do | Expect |
| --- | --- | --- |
| 1.1 | `Scan Folder…` and choose the large folder | Tracks appear while the scan runs, and the count in the message rises |
| 1.2 | Scroll, search and sort during the scan | No visible stalls |
| 1.3 | Open a song and play it during the scan | It opens and plays without gaps |
| 1.4 | Wait for the scan to end | The totals fit the folder; files that could not be read are under `Import Failures` |
| 1.5 | Use the list while analyses end | Each row changes to its result; no visible stalls |
| 1.6 | Scan another folder and close the app part-way | It closes promptly; after a restart the tracks already listed are there |
| 1.7 | Scan that folder again | The rest are added, with no duplicates |
| 1.8 | Repeat 1.1 from the slow or network drive | The app stays usable |

## 2. Stop Import (Plan 18)

| # | Do | Expect |
| --- | --- | --- |
| 2.1 | Look at `Stop Import` with no import running | It is shown but disabled |
| 2.2 | Start a scan, then click it | "Stopping the import…", then "Import stopped." with the totals |
| 2.3 | Look at the list | The tracks found so far stay, and their analysis goes on |
| 2.4 | Start two scans, then click it | Both stop, reported as one |
| 2.5 | Repeat 2.2 on the slow or network drive | Note how long it takes to stop |
| 2.6 | Reach and press it with the keyboard and a screen reader | It is announced by name, and as disabled when it is |

## 3. Saved calibration (Plan 19)

| # | Do | Expect |
| --- | --- | --- |
| 3.1 | In `Audio & Privacy`, choose the devices and click `Run Automatic Loopback Calibration` | "Calibrated (… ms measured)" |
| 3.2 | Restart, choose the same devices and open `Audio & Privacy` | "Loaded saved calibration" with the same figure |
| 3.3 | Change to the second output | The first figure is not used |
| 3.4 | Change back | The first figure returns |

## 4. Out-of-date marks (Plan 20)

The analysis method has not changed yet, so no track is marked by itself. With the app **closed**, make the **test** library look older:

```sh
# macOS; on Linux use "$HOME/rusty-voice-check/rusty-voice/library.sqlite"
sqlite3 "$HOME/rusty-voice-check/Library/Application Support/rusty-voice/library.sqlite" \
  "UPDATE tracks SET algorithm_version = 'earlier' WHERE algorithm_version IS NOT NULL;"
```

| # | Do | Expect |
| --- | --- | --- |
| 4.1 | Start the app | Analysed tracks show "· earlier analysis"; a line above the filters gives their number; nothing is analysed yet |
| 4.2 | Open and play a marked track | It works as before |
| 4.3 | Click `Analyse Again`, then `Pause Queue` and `Resume Queue` | The queue pauses and goes on; the app stays usable |
| 4.4 | Let some finish | Their marks go, and the number falls |

## 5. Review window (Plans 20, 21, 22 and 26)

| # | Do | Expect |
| --- | --- | --- |
| 5.1 | On two tracks, change a note and click `Save Revision`. Then `Re-analyse` both | A window asks about one, by name; after an answer it asks about the other |
| 5.2 | Answer `Cancel (Keep Existing)` | The melody is unchanged |
| 5.3 | Change a note without saving, then re-analyse the track | The window appears, and the change is still on screen |
| 5.4 | Answer `Keep My Edits + Merge New Regions` | The changed note is kept beside the new ones |
| 5.5 | Select several notes in turn and change each | Only the selected note changes |
| 5.6 | Repeat 5.3 and answer `Replace All with New Automatic` | Only the new melody is left |
| 5.7 | While the window is open, click the controls behind it | In GPUI nothing happens. In egui they still work; note anything confusing |
| 5.8 | Change notes in one track while the queue analyses others | Editing stays smooth, and no window appears for the other tracks |
| 5.9 | Read and answer it with large labels, the keyboard and a screen reader | The text fits, and each button is announced by name |
| 5.10 | Delete a note, re-analyse the track and answer `Keep My Edits + Merge New Regions` | The window says how many new notes are left out, and the note stays gone |

## 6. Unsaved melody edits, and deleting a track, profile, attempt or take (Plans 23, 29 to 34, 36, 38 and 40)

| # | Do | Expect |
| --- | --- | --- |
| 6.1 | Change a note without saving, then open another track | After loading, a window names both tracks. The first melody is still there |
| 6.2 | Answer `Keep Editing` | Nothing changes, and playback goes on if it was running |
| 6.3 | Repeat 6.1 and answer `Save Edits`; then open the first track again | The change is there |
| 6.4 | Repeat 6.1 and answer `Discard Edits`; then open the first track again | The change is gone |
| 6.5 | Record an attempt, change a note, then click `Reopen` | The window asks before the attempt is reopened |
| 6.6 | Open a long song and change a note while it loads | The window still asks |
| 6.7 | Read and answer it as in 5.9 | As in 5.9 |
| 6.8 | Change a note without saving, then click `Delete Track Data` for that track; answer `Keep Track` | A window says what is lost, unsaved edits included, and offers no way to save. The track and the change stay |
| 6.9 | Repeat 6.8 and answer `Delete Track` | The track is gone from the library, and its file is still on the disk |
| 6.10 | Repeat 6.8 and 6.9 with a track that is not open | The window names that track and says nothing about unsaved edits |
| 6.11 | Read and answer it as in 5.9 | As in 5.9 |
| 6.12 | Add a second profile, record an attempt, click `Delete Active Profile` and answer `Keep Profile` | A window names the profile and says what is lost. Nothing changes |
| 6.13 | Repeat 6.12 and answer `Delete Profile`, with the track still open | The profile is gone, and the Practice tab shows only the other singer's attempts |
| 6.14 | Read and answer it as in 5.9 | As in 5.9 |
| 6.15 | Record an attempt and save a preset, add a profile with the track still open, then choose the first profile again | The new singer sees no attempts, presets or phrase score. The first singer's attempt and preset are back |
| 6.16 | Repeat 6.5, and choose another profile while the window is open | The window closes, the edits are still there and unsaved, and no attempt is reopened |
| 6.17 | Play a track, click `Delete Track Data` for it and wait before answering `Delete Track` | It plays until the answer, and then stops |
| 6.18 | Go to the Practice tab, then press the space bar and `R` | Nothing is heard |
| 6.19 | Turn on `Record Takes`, record two attempts, click `Delete` on the older one and answer `Keep Attempt` | A window gives that attempt's number and score, and says that its take goes too. Nothing changes |
| 6.20 | Click `Delete Take 1` and answer `Delete Take` | The window says that the score is kept. The attempt stays, and can no longer be played |
| 6.21 | Repeat 6.19 and answer `Delete Attempt` | The window no longer mentions a take. Only the older attempt goes |
| 6.22 | Read and answer it as in 5.9 | As in 5.9 |
| 6.23 | Click `Play Take` on a long take, then choose another profile | The recording stops. The pitch line on the Practice tab is gone |
| 6.24 | Start the guided exercise, sing until `Confirm Suggested Range` appears, then add a profile | The exercise ends, and the system no longer shows the microphone in use. `Low note` and `High note` are A2 and C4 |
| 6.25 | Repeat 6.24 with `Start Warm-up`, choosing a profile with a saved range | The warm-up ends without a result line, and the boxes show that profile's range |
| 6.26 | Import several songs, open `Analysis Queue` on the Library tab, and delete one song while another is analysed | The deleted song is no longer in the queue. The others stay and are analysed |

## 7. Closing with unsaved melody edits (Plans 24 and 25)

| # | Do | Expect |
| --- | --- | --- |
| 7.1 | Change a note without saving, then click the window's close button | A window asks about closing the app, which stays open |
| 7.2 | Answer `Keep Editing` | Nothing changes |
| 7.3 | Close again and answer `Save Edits`; then start the app and open the track | The app closed, and the change is there |
| 7.4 | Repeat with `Discard Edits` | The app closed, and the change is gone |
| 7.5 | With nothing unsaved, close the window | It closes at once |
| 7.6 | Change a note, minimise the window, then close it from the taskbar or Dock preview, where the system offers that | The window comes back with the question |
| 7.7 | On Windows and Linux, close with the keyboard, such as Alt+F4 | As 7.1 |
| 7.8 | On macOS, change a note, then press Cmd+Q; answer `Keep Editing` | The question appears; the app stays open. With `--gpui` there is no menu, so Cmd+Q may do nothing |
| 7.9 | On macOS, do the same with `Quit` in the menu (`--egui` only) and in the Dock | As 7.8 |
| 7.10 | Quit from the Dock again and answer `Discard Edits` | The app ends and leaves the Dock |
| 7.11 | On macOS, minimise the window, or hide the app with Cmd+H, then quit from the Dock | The window comes back with the question |
| 7.12 | On macOS, quit with nothing unsaved | The app ends at once |
| 7.13 | On macOS, change a note, then log out | The app asks, and logging out stops |

## 8. Audio after a pause or a device change, and in loops (Plans 15, 27 and 28)

| # | Do | Expect |
| --- | --- | --- |
| 8.1 | Pause a song, then select a note in the target list | Its reference tone is heard |
| 8.2 | Turn on `Record Takes`, record an attempt, pause, then `Play Take` | The recording is heard |
| 8.3 | Change the output, then `Play Test Tone (440 Hz)` | The tone comes from the new output |
| 8.4 | Unplug the output while a loop plays | Playback stops with "Audio Route Interrupted", and the app can go on with another output |
| 8.5 | Pause in the middle of a word, then `Play`. Repeat a few times | The word goes on, and nothing is missing |
| 8.6 | Repeat 8.5 at 70% speed, and in another key | As 8.5, after a very short silence |
| 8.7 | Turn on `Loop A–B`, click `Restart Phrase` and sing four passes | Each pass gets its own score |
| 8.8 | While a song plays, drag a loop over a part already heard, and sing it once | The first pass gets a score |
| 8.9 | Let a song play to its end, then turn on `Loop A–B` and click `Play` | The last 8 s are looped |
| 8.10 | With takes recorded, sing a loop whose last note is held to its end, twice round. Play the takes | The last note counts in both scores, and is heard to its end in both takes |
| 8.11 | At full speed and without a loop, with takes recorded, sing a song to its end, and hold its last note. Look at the history, and play the take | The button shows `Pause` until the song has ended. The pass is in the history, its last note counts, and the take holds it to its end |
| 8.12 | After calibrating, leave the microphone at the speaker, and play a song with clear entries in `Sing Along`, on `Standard`. Write down the median of the timing line | The entries are on time, and the median is within about 30 ms |
| 8.13 | Open a song analysed before Plan 54. Click `Analyse Again`, and repeat 8.12 at 50% speed on `Advanced` | The song is marked "earlier analysis" until it is analysed again. The entries are on time |
| 8.14 | Record a low voice alone, with rests, in an ordinary room. Import it as an isolated vocal, and sing along with it | The rests have no notes, or few. The sung notes are not marked as uncertain, and the attempt has a score |

## 9. Deleting everything (Plans 39 and 40)

**Do this last, and only with the test library:** it empties the library that the app is using. On Windows, check first that your renamed folder is still there.

| # | Do | Expect |
| --- | --- | --- |
| 9.1 | Add a profile, save a range for it, and start the guided exercise. On the Audio & Privacy tab, click `Delete All Local Data…`, then `Cancel` | Nothing is deleted |
| 9.2 | Click it again, then `Yes, Delete All` | The library is empty, and `Analysis Queue` is gone. The Profile & Range tab shows only `Default Singer`, without a range, and no exercise |
| 9.3 | Import a song, open it, sing a pass and click `Save Loop / Key` | Both are saved, without an error |
| 9.4 | Start the app again | There is still one `Default Singer`, with that attempt and preset |

## Not covered

These need a library made by an earlier version of the app, a damaged one, analyses that differ, or a long measurement:

- a calibration saved before an update is still loaded after it (Plan 19);
- the first start after updating a large real library (Plan 20);
- the underrun count over a 30-minute wired session (Plan 15);
- the lines, buttons and windows about attempts and presets that cannot be read, which need a damaged library (Plans 37 and 41);
- a deleted note that one analysis misses and a later one finds again (Plans 42, 45 and 46);
- the review of a new analysis when the saved melody, its analysis or an earlier version of either cannot be read, which needs a damaged library (Plans 43, 44 and 48);
- the disabled `Reset to Auto` button and its explanation when the analysis cannot be read, which needs a damaged library (Plans 47 and 48).

## Afterwards

Close the app and delete `rusty-voice-check` yourself. It holds the test library, including any takes you recorded. On Windows, put your renamed folder back.

## Results

None yet. For each run, add:

- date, commit, and frontend (`--egui` or `--gpui`);
- computer, system version, and display scaling;
- output, microphone, and sample rate;
- number of songs scanned, and the kind of drive;
- the lines that failed or were not tried, with what happened instead.
