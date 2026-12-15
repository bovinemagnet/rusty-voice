# Test fixture provenance

## tone_a4_44k1_cbr128.mp3

- Content: one second of a 440 Hz sine tone, 44.1 kHz stereo, 128 kbps CBR.
- Generated with:
  `ffmpeg -f lavfi -i "sine=frequency=440:duration=1" -ar 44100 -ac 2 -b:a 128k crates/separator/tests/data/tone_a4_44k1_cbr128.mp3`
- SHA-256: `fdd17bf1b9aba5cd0db07680c2d4cd071e7ebc1301c48f5edfb94a066f4dda21`
- Rights: self-generated, no third-party rights.

WAV and FLAC fixtures are synthesised by byte writers inside `tests/files.rs`.
