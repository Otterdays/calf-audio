# CALF Player (scaffold)

Architecture:
- `app/`: Flutter UI (desktop, Android, iOS).
- `calf_core/`: Rust core exposing a C ABI for loading/reading .calf PCM.
- `calf_core` depends on `calf_codec` (the Rust codec library).

Playback plan:
- Rust core decodes .calf to PCM and exposes frame reads.
- Audio output via miniaudio (to be wired).
- Seek/gapless handled by frame cursors and pre-buffering.
- Library uses in-file metadata only; scanning/sorting in app state.
