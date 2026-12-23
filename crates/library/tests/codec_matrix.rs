//! Plan 3 Slice 6 codec matrix tests: mono/stereo 16-bit & 24-bit WAV at 44.1/48 kHz,
//! mono/stereo FLAC (with Vorbis Comment tags) at 44.1/48 kHz, minimal CBR/VBR MP3
//! probing, Unicode paths, corrupt files, missing drives, relinking, and strict
//! read-only original file immutability (SHA-256 verified before and after).

use std::fs;
use std::io::Write;
use std::path::Path;

use rusty_voice_library::{
    DecodeError, LibraryDb, compute_file_sha256, decode_audio_file, decode_audio_file_cancellable,
    import_paths, probe_audio_file, rescan_library, scan_paths,
};
use tempfile::TempDir;

fn synth_i16_tone(freq_hz: f64, sr: u32, frames: usize, channels: usize) -> Vec<i16> {
    let mut out = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        let t = i as f64 / f64::from(sr);
        let s =
            ((2.0 * std::f64::consts::PI * freq_hz * t).sin() * 0.4 * f64::from(i16::MAX)) as i16;
        for _ in 0..channels {
            out.push(s);
        }
    }
    out
}

fn write_wav_pcm(path: &Path, sr: u32, channels: u16, bits: u16, samples_i16: &[i16]) {
    let bytes_per_sample = (bits / 8) as usize;
    let data_bytes = (samples_i16.len() * bytes_per_sample) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sr * u32::from(channels) * u32::from(bits / 8);
    let block_align = channels * (bits / 8);

    let mut f = fs::File::create(path).unwrap();
    f.write_all(b"RIFF").unwrap();
    f.write_all(&riff_size.to_le_bytes()).unwrap();
    f.write_all(b"WAVE").unwrap();
    f.write_all(b"fmt ").unwrap();
    f.write_all(&16_u32.to_le_bytes()).unwrap();
    f.write_all(&1_u16.to_le_bytes()).unwrap();
    f.write_all(&channels.to_le_bytes()).unwrap();
    f.write_all(&sr.to_le_bytes()).unwrap();
    f.write_all(&byte_rate.to_le_bytes()).unwrap();
    f.write_all(&block_align.to_le_bytes()).unwrap();
    f.write_all(&bits.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&data_bytes.to_le_bytes()).unwrap();
    for &s in samples_i16 {
        if bits == 16 {
            f.write_all(&s.to_le_bytes()).unwrap();
        } else if bits == 24 {
            let v = i32::from(s) << 8;
            let b = v.to_le_bytes();
            f.write_all(&b[0..3]).unwrap();
        }
    }
}

fn crc8_flac(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn crc16_flac(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Writes a valid minimal 16-bit verbatim-subframe FLAC file with Vorbis Comment tags.
fn write_minimal_flac(
    path: &Path,
    sr: u32,
    channels: u8,
    block_size: u16,
    title: &str,
    artist: &str,
) {
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");

    // 1. STREAMINFO metadata block (type 0, not last -> 0x00, len 34)
    out.push(0x00);
    out.extend_from_slice(&[0x00, 0x00, 34]);
    out.extend_from_slice(&block_size.to_be_bytes()); // min block size
    out.extend_from_slice(&block_size.to_be_bytes()); // max block size
    out.extend_from_slice(&[0, 0, 0]); // min frame size unknown
    out.extend_from_slice(&[0, 0, 0]); // max frame size unknown

    // 20-bit sample rate | 3-bit (ch-1) | 5-bit (bps-1 = 15) | 36-bit total samples
    let total_samples = u64::from(block_size);
    let packed: u64 = (u64::from(sr) << 44)
        | (u64::from(channels - 1) << 41)
        | (15_u64 << 36)
        | (total_samples & 0x000F_FFFF_FFFF);
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]); // MD5 = 0 (unset)

    // 2. VORBIS_COMMENT metadata block (type 4, last -> 0x84)
    let mut vc = Vec::new();
    let vendor = b"rusty-voice-test";
    vc.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    vc.extend_from_slice(vendor);
    let comments = [format!("TITLE={title}"), format!("ARTIST={artist}")];
    vc.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for c in &comments {
        let cb = c.as_bytes();
        vc.extend_from_slice(&(cb.len() as u32).to_le_bytes());
        vc.extend_from_slice(cb);
    }
    let vc_len = vc.len() as u32;
    out.push(0x84); // last=1, type=4 (VORBIS_COMMENT)
    out.push(((vc_len >> 16) & 0xFF) as u8);
    out.push(((vc_len >> 8) & 0xFF) as u8);
    out.push((vc_len & 0xFF) as u8);
    out.extend_from_slice(&vc);

    // 3. Single FLAC audio frame with verbatim 16-bit subframes.
    let mut frame = Vec::new();
    frame.push(0xFF);
    frame.push(0xF8); // sync + fixed blocksize
    // Block size code: 0x06 (get 8-bit bs-1) or 0x07 (get 16-bit bs-1), sample rate code: 0x0A (48k) or 0x09 (44.1k)
    let sr_code: u8 = match sr {
        44_100 => 0x09,
        48_000 => 0x0A,
        _ => panic!("unsupported test sr"),
    };
    frame.push((0x07 << 4) | sr_code);
    // Channel assignment: 0 = mono, 1 = left/right stereo; sample size = 4 (16-bit); reserved 0
    let ch_assign = channels - 1;
    frame.push((ch_assign << 4) | (0x04 << 1));
    frame.push(0x00); // UTF-8 coded frame number 0
    frame.extend_from_slice(&(block_size - 1).to_be_bytes()); // 16-bit blocksize - 1
    let hdr_crc = crc8_flac(&frame);
    frame.push(hdr_crc);

    // Subframes (verbatim: header byte = 0b0_000001_0 = 0x02, followed by raw big-endian i16 samples)
    let tone = synth_i16_tone(220.0, sr, usize::from(block_size), 1);
    for _ch in 0..channels {
        frame.push(0x02); // 0 padding bit, 000001 verbatim, 0 no wasted bits
        for &s in &tone {
            frame.extend_from_slice(&s.to_be_bytes());
        }
    }
    let frame_crc = crc16_flac(&frame);
    frame.extend_from_slice(&frame_crc.to_be_bytes());
    out.extend_from_slice(&frame);

    fs::write(path, out).unwrap();
}

/// Writes a valid minimal MPEG-1 Layer III CBR or VBR MP3 file (44.1 kHz or 48 kHz, mono or stereo).
fn write_minimal_mp3(path: &Path, sr: u32, stereo: bool, vbr_mix: bool) {
    // MPEG-1 Layer III frame header:
    // sync (11 bits = 0x7FF), MPEG1 (11), Layer III (01), no CRC (1) -> 0xFF, 0xFB
    // Bitrate index: 9 = 128 kbps, 11 = 192 kbps.
    // Sample rate index: 0 = 44100 Hz, 1 = 48000 Hz.
    let sr_idx: u8 = if sr == 44_100 { 0 } else { 1 };
    let mode_bits: u8 = if stereo { 0x00 } else { 0xC0 }; // stereo=00, mono=11

    let make_frame = |br_idx: u8, bitrate_bps: u32| -> Vec<u8> {
        let frame_len = (144 * bitrate_bps / sr) as usize;
        let mut f = vec![0u8; frame_len];
        f[0] = 0xFF;
        f[1] = 0xFB;
        f[2] = (br_idx << 4) | (sr_idx << 2);
        f[3] = mode_bits;
        f
    };

    let mut data = Vec::new();
    for i in 0..6 {
        if vbr_mix && i % 2 == 1 {
            data.extend_from_slice(&make_frame(11, 192_000));
        } else {
            data.extend_from_slice(&make_frame(9, 128_000));
        }
    }
    fs::write(path, data).unwrap();
}

#[test]
fn codec_matrix_wav_16_24_flac_tags_mp3_cbr_vbr_unicode_and_read_only_hashes() {
    let tmp = TempDir::new().unwrap();
    let unicode_dir = tmp.path().join("Édith_声楽_Matrix");
    fs::create_dir_all(&unicode_dir).unwrap();

    // 1. WAV matrix: 16-bit & 24-bit, mono & stereo, 44.1 & 48 kHz.
    let wav_cases = [
        ("wav_16_mono_44k.wav", 44_100u32, 1u16, 16u16),
        ("wav_16_stereo_48k.wav", 48_000, 2, 16),
        ("wav_24_mono_48k.wav", 48_000, 1, 24),
        ("wav_24_stereo_44k.wav", 44_100, 2, 24),
    ];
    let mut tracked_files = Vec::new();
    for (name, sr, ch, bits) in wav_cases {
        let p = unicode_dir.join(name);
        let pcm = synth_i16_tone(220.0, sr, (sr / 4) as usize, usize::from(ch));
        write_wav_pcm(&p, sr, ch, bits, &pcm);
        let hash_before = compute_file_sha256(&p).unwrap();
        let meta = probe_audio_file(&p).unwrap();
        assert_eq!(meta.sample_rate_hz, sr);
        assert_eq!(meta.channels, usize::from(ch));
        let dec = decode_audio_file(&p).unwrap();
        assert_eq!(dec.sample_rate_hz, sr);
        assert!(!dec.stereo_interleaved.is_empty());
        assert_eq!(compute_file_sha256(&p).unwrap(), hash_before);
        tracked_files.push((p, hash_before));
    }

    // 2. FLAC matrix: mono & stereo at 44.1 kHz & 48 kHz with Vorbis Comment tags!
    let flac_cases = [
        ("flac_mono_44k.flac", 44_100u32, 1u8, "Aria 44k", "Soprano"),
        ("flac_stereo_48k.flac", 48_000, 2, "Chorus 48k", "Baritone"),
    ];
    for (name, sr, ch, title, artist) in flac_cases {
        let p = unicode_dir.join(name);
        write_minimal_flac(&p, sr, ch, 1024, title, artist);
        let hash_before = compute_file_sha256(&p).unwrap();
        let meta = probe_audio_file(&p).unwrap();
        assert_eq!(meta.sample_rate_hz, sr);
        assert_eq!(meta.channels, usize::from(ch));
        assert_eq!(meta.title, title);
        assert_eq!(meta.artist, artist);
        let dec = decode_audio_file(&p).unwrap();
        assert_eq!(dec.sample_rate_hz, sr);
        assert_eq!(dec.stereo_interleaved.len(), 1024 * 2);
        assert_eq!(compute_file_sha256(&p).unwrap(), hash_before);
        tracked_files.push((p, hash_before));
    }

    // 3. MP3 CBR & VBR matrix at 44.1 kHz & 48 kHz!
    let mp3_cases = [
        ("mp3_cbr_44k.mp3", 44_100u32, true, false),
        ("mp3_vbr_48k.mp3", 48_000, false, true),
    ];
    for (name, sr, stereo, vbr) in mp3_cases {
        let p = unicode_dir.join(name);
        write_minimal_mp3(&p, sr, stereo, vbr);
        let hash_before = compute_file_sha256(&p).unwrap();
        let meta = probe_audio_file(&p).unwrap();
        assert_eq!(meta.sample_rate_hz, sr);
        let dec = decode_audio_file(&p).unwrap();
        assert_eq!(dec.sample_rate_hz, sr);
        assert!(!dec.stereo_interleaved.is_empty());
        assert_eq!(compute_file_sha256(&p).unwrap(), hash_before);
        tracked_files.push((p, hash_before));
    }

    // 4. Corrupt files reported individually without halting valid imports.
    fs::write(unicode_dir.join("corrupt.flac"), b"fLaC_CORRUPT").unwrap();
    fs::write(unicode_dir.join("corrupt.mp3"), b"NOT_AN_MP3").unwrap();

    let db = LibraryDb::open_in_memory().unwrap();
    let report = import_paths(&db, std::slice::from_ref(&unicode_dir)).unwrap();
    assert_eq!(
        report.imported.len(),
        8,
        "all 8 valid WAV/FLAC/MP3 files must import"
    );
    assert_eq!(
        report.failures.len(),
        2,
        "both corrupt files must be reported individually"
    );

    // Verify every single original file hash is byte-for-byte unchanged after import & decode!
    for (p, hash_before) in &tracked_files {
        assert_eq!(&compute_file_sha256(p).unwrap(), hash_before);
    }

    // Missing drive / moved file -> rescan preserves record and relink restores availability.
    let (first_path, _) = &tracked_files[0];
    let moved = tmp.path().join("moved_wav.wav");
    fs::rename(first_path, &moved).unwrap();
    let (avail, missing) = rescan_library(&db).unwrap();
    assert_eq!(avail, 7);
    assert_eq!(missing, 1);

    let track = db
        .find_track_by_path(&first_path.to_string_lossy())
        .unwrap()
        .unwrap();
    assert!(
        db.relink_track(&track.id, &moved.to_string_lossy())
            .unwrap()
    );
    assert!(db.get_track(&track.id).unwrap().unwrap().available);
}

#[test]
fn decode_audio_file_cancellable_interrupts_mid_file_without_completing() {
    let tmp = TempDir::new().unwrap();
    let wav = tmp.path().join("long_cancel.wav");
    // 4 seconds of 48 kHz stereo PCM -> spans many Symphonia packets.
    let pcm = synth_i16_tone(220.0, 48_000, 48_000 * 4, 2);
    write_wav_pcm(&wav, 48_000, 2, 16, &pcm);

    let mut checks = 0usize;
    let err = decode_audio_file_cancellable(&wav, || {
        checks += 1;
        checks >= 3
    })
    .unwrap_err();
    assert!(matches!(err, DecodeError::Cancelled));
    assert!(checks >= 3);
}

/// Writes a short WAV whose contents depend on `freq_hz`.
fn write_tone(path: &Path, freq_hz: f64) {
    let pcm = synth_i16_tone(freq_hz, 48_000, 4_800, 1);
    write_wav_pcm(path, 48_000, 1, 16, &pcm);
}

/// LIB-01: each file can be used as soon as it has been read.
#[test]
fn scanning_hands_over_files_as_they_are_found() {
    let tmp = TempDir::new().unwrap();
    let good = [tmp.path().join("a.wav"), tmp.path().join("b.wav")];
    write_tone(&good[0], 220.0);
    write_tone(&good[1], 330.0);
    let broken = tmp.path().join("broken.flac");
    fs::write(&broken, b"fLaC_CORRUPT").unwrap();
    let notes = tmp.path().join("notes.txt");
    fs::write(&notes, b"text").unwrap();
    let missing = tmp.path().join("missing.wav");
    let paths = [
        good[0].clone(),
        broken.clone(),
        notes,
        missing.clone(),
        good[1].clone(),
    ];

    // Taking what was found so far leaves only the rest.
    let mut taken = Vec::new();
    let rest = scan_paths(
        &paths,
        || false,
        |found| {
            if found.probed.len() + found.failures.len() == 2 {
                taken.push(std::mem::take(found));
            }
        },
    );
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].probed[0].path, good[0]);
    assert_eq!(taken[0].failures[0].path, broken);
    assert_eq!(taken[1].failures[0].path, missing);
    assert_eq!(taken[1].probed[0].path, good[1]);
    assert_eq!(taken[1].ignored_unsupported, 1);
    assert!(rest.probed.is_empty() && rest.failures.is_empty());

    // Cancelling part-way reads no further files, in a list or in a folder.
    for paths in [&good[..], &[tmp.path().to_path_buf()]] {
        let read = std::cell::Cell::new(0);
        scan_paths(paths, || read.get() == 1, |_| read.set(read.get() + 1));
        assert_eq!(read.get(), 1);
    }
}

/// LIB-02: an import says which existing tracks it changed, and adds no copies of a
/// file whose contents changed once.
#[test]
fn importing_again_reports_returned_and_moved_tracks_and_adds_no_copies() {
    let tmp = TempDir::new().unwrap();
    let folder = tmp.path().join("music");
    fs::create_dir(&folder).unwrap();
    let first = folder.join("song.wav");
    write_tone(&first, 220.0);
    let db = LibraryDb::open_in_memory().unwrap();
    let import = || import_paths(&db, std::slice::from_ref(&folder)).unwrap();
    let id = import().imported[0].id.clone();
    assert!(import().updated.is_empty(), "nothing changed");

    db.set_track_availability(&id, false).unwrap();
    let returned = import().updated;
    assert_eq!(returned.len(), 1);
    assert!(returned[0].id == id && returned[0].available);

    let moved = folder.join("moved.wav");
    fs::rename(&first, &moved).unwrap();
    let relinked = import().updated;
    assert_eq!(relinked.len(), 1);
    assert_eq!(relinked[0].id, id);
    assert_eq!(relinked[0].source_path, moved.to_string_lossy());

    write_tone(&moved, 330.0);
    assert_eq!(import().imported.len(), 1, "new contents are a new track");
    for _ in 0..2 {
        let again = import();
        assert_eq!((again.imported.len(), again.skipped_unchanged), (0, 1));
    }
    assert_eq!(db.list_tracks().unwrap().len(), 2);
}
