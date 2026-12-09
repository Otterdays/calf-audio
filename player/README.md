# CALF Player (Desktop & Android)

Cross-platform Flutter music player backed by the Rust `calf_core` audio engine (`cpal` + `calf-codec`).

## Architecture

- `app/` — Flutter UI for Linux desktop and Android.
- `calf_core/` — Rust shared library (`libcalf_core.so`) exposing a C ABI for header metadata probing, `.calf` decoding, and audio output via `cpal` (ALSA/PulseAudio/PipeWire on Linux, Oboe/AAudio on Android).
- `calf_core` depends directly on `codec/` (`calf-codec`).

## Run on Linux Desktop

```bash
./player/run_player.sh
```

On first run, this builds `calf_core` (release) and the Flutter Linux desktop bundle, then launches the player.

## Build for Android

### Requirements

- [Rust and Cargo](https://rustup.rs/) with `rustup`
- [Flutter SDK](https://docs.flutter.dev/get-started/install)
- Android SDK & NDK (API 24+, auto-detected from `ANDROID_NDK_HOME` or `$HOME/Android/Sdk/ndk`)

### Build the APK

```bash
./player/build_android.sh --release
```

The script:
1. Installs any missing Rust Android targets (`aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`).
2. Cross-compiles `calf_core` for `arm64-v8a`, `armeabi-v7a`, and `x86_64` using the Android NDK clang toolchain.
3. Copies `libcalf_core.so` into `player/app/android/app/src/main/jniLibs/<abi>/`.
4. Builds the Flutter APK at `player/app/build/app/outputs/flutter-apk/app-release.apk`.

Optional flags and environment variables:
- `--debug` — build a debug APK instead of release.
- `--libs-only` — only cross-compile and copy the `.so` libraries without running `flutter build apk`.
- `CALF_ANDROID_ABIS="arm64-v8a"` — restrict which ABIs are compiled (faster local iteration).
- `ANDROID_NDK_HOME` — explicit path to your Android NDK directory.

### Install and play `.calf` files on Android

```bash
adb install -r player/app/build/app/outputs/flutter-apk/app-release.apk
```

In the Android app:
- Paste a YouTube URL into the **YouTube URL → .calf** bar, pick a profile (`Ultra`, `Balanced`, `Studio`), and tap **Convert** — audio is downloaded, decoded on-device with Android `MediaCodec`, and encoded to `.calf` natively in Rust.
- Open **Settings** (gear icon) to toggle saving converted `.calf` files to public `Downloads/CALF` or pick a custom save folder via Android's folder picker.
- Tap **Import** to pick existing `.calf` files via Android's file picker, open `.calf` files directly from the Android Files app, or push files with `adb push` into `/sdcard/Android/data/com.calfaudio.calf_player/files/calf/`.
