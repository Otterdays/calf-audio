# CALF Roadmap

## Phase 1 — Codec v2 (done)
- Variable long/short block switching on transients.
- Metadata in .calf headers (title, artist, album, genre, year, track).
- CLI `set-meta` and metadata-aware `info`.
- Legacy v1 decode support.

## Phase 2 — Desktop Player Alpha (done)
- [x] Flutter app scaffold
- [x] Rust core FFI scaffold
- [x] cpal output backend (`player/calf_core`)
- [x] Play/pause/stop/prev/next + seek + volume wiring
- [x] Library scan + filter + sort by metadata

## Phase 3 — Streaming and Seek
- Replace full-file decode with frame-streaming decoder.
- Ring buffer between decoder and audio callback.
- Seek by frame/sample with buffer reset.
- Gapless queue pre-buffering.

## Phase 4 — Mobile (in progress)
- [x] Android build and native packaging of Rust core (`arm64-v8a`, `armeabi-v7a`, `x86_64` via `player/build_android.sh`)
- [x] Android `.calf` file import picker (Storage Access Framework) and open-with intent
- [x] On-device Android YouTube → `.calf` conversion (`MediaCodec` + Rust `calf_core`) and save location settings toggle
- [ ] iOS build and native packaging
- [ ] Background playback and lock-screen media controls

## Phase 5 — Player Polish
- Playlists, shuffle, repeat.
- Real-time spectrum visualizer.
- Volume, device selection, replay gain.
- Search and smart sorting.

## Phase 6 — Release
- Cross-platform installers.
- Documentation and onboarding.
- Performance benchmarks and regression tests.
