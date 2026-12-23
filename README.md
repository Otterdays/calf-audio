<div align="center">
  <img src="docs/icon.svg" alt="CALF Audio logo" width="84" />
  <h1>CALF Audio</h1>
  <p><strong>Convert YouTube audio into compact <code>.calf</code> files and play them on your computer.</strong></p>

  <p>
    <a href="#technical-details"><img src="https://img.shields.io/badge/Version-0.1.0-5C7CFF?style=for-the-badge&amp;labelColor=0E121B" alt="Version 0.1.0" /></a>
    <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2021_Edition-38E8B0?style=for-the-badge&amp;labelColor=0E121B&amp;logo=rust&amp;logoColor=white" alt="Rust 2021 Edition" /></a>
    <a href="https://www.python.org/"><img src="https://img.shields.io/badge/Python-3.15%2B-5C7CFF?style=for-the-badge&amp;labelColor=0E121B&amp;logo=python&amp;logoColor=white" alt="Python 3.15+" /></a>
    <a href="#android--desktop-player-player"><img src="https://img.shields.io/badge/Flutter-Linux_%26_Android-38E8B0?style=for-the-badge&amp;labelColor=0E121B&amp;logo=flutter&amp;logoColor=white" alt="Flutter Linux and Android" /></a>
    <a href="https://github.com/Otterdays/calf-audio/commits/main"><img src="https://img.shields.io/github/last-commit/Otterdays/calf-audio?style=for-the-badge&amp;labelColor=0E121B&amp;color=5C7CFF" alt="Last Commit" /></a>
    <a href="https://github.com/Otterdays/calf-audio/stargazers"><img src="https://img.shields.io/github/stars/Otterdays/calf-audio?style=for-the-badge&amp;labelColor=0E121B&amp;color=38E8B0&amp;logo=github&amp;logoColor=white" alt="GitHub Stars" /></a>
  </p>

  <p>
    <a href="https://otterdays.github.io/calf-audio/">Project page</a> ·
    <a href="#install-and-launch">Install and launch</a> ·
    <a href="#use-the-app">Use the app</a> ·
    <a href="#technical-details">Technical details</a>
  </p>
</div>

## What this project is

CALF Audio is a small desktop app for turning a YouTube video into an audio file in the project's own `.calf` format. It includes a local browser interface as an alternative to the desktop window. Converted files can be played from the app, and the standalone Rust codec can also encode WAV files, decode `.calf` files, and inspect file metadata.

The repository also includes a Flutter + Rust `.calf` music player in `player/` supporting Linux desktop and Android.

### What the app does

- Converts a single YouTube video to `.calf` audio.
- Offers `ultra`, `balanced`, and `studio` encoding profiles.
- Saves track metadata when it is available.
- Lets you choose an output folder, browse saved files, and play selected `.calf` files.
- Can generate a short synthetic sample and optionally save a 128 kbps MP3 alongside a conversion for comparison.
- Provides a local web interface for converting and playing files in a browser.

The `.calf` format is designed for compact, perceptually coded audio. File size and sound quality vary with the source and selected profile; the profiles are convenience presets, not a guarantee that every file will be smaller than an MP3.

## Install and launch

### Requirements

- Git
- [Rust and Cargo](https://rustup.rs/) to build the audio codec
- [`uv`](https://docs.astral.sh/uv/getting-started/installation/) to create the Python environment and install app dependencies
- A supported Linux desktop environment for the Tkinter desktop window. Linux may also need Tkinter and an audio playback utility such as `paplay`, `aplay`, or `pw-play`.

The project pins Python through `.python-version`; `uv` will manage the required Python version. You do not need to install `yt-dlp` or FFmpeg separately: Python dependencies provide `yt-dlp` and `imageio-ffmpeg`.

### Get the project

```bash
git clone https://github.com/Otterdays/calf-audio.git
cd calf-audio
```

### Launch the desktop app

```bash
./run.sh
```

On first launch, the script builds the Rust codec and `uv` prepares the Python environment. Later launches reuse those local files.

If the script is not executable, run `chmod +x run.sh` once and try again.

### Run the browser interface

```bash
uv run python app/server.py
```

Open [http://127.0.0.1:8765](http://127.0.0.1:8765) in a browser on the same computer. Stop the local server with `Ctrl+C` in the terminal.

## Use the app

1. Set the output folder. By default, files go into the project's `output/` directory.
2. Paste a YouTube video URL.
3. Choose a profile:
   - `ultra` prioritizes smaller files.
   - `balanced` is the default general-purpose option.
   - `studio` prioritizes retaining more audio detail.
4. Optionally request a side-by-side 128 kbps MP3, then select **Convert**.
5. Select a saved `.calf` file to play it, or open the output folder to manage files.

Use **Run 8s Synth Test** in the desktop app to create a local sample without downloading a video. YouTube availability and access restrictions are controlled by YouTube and may affect downloads.

## Android & Desktop Player (`player/`)

In addition to the converter app, `player/` provides a dedicated Flutter player backed by the Rust `calf_core` audio engine (`cpal` on Linux, Oboe/AAudio on Android):

```bash
# Launch Linux desktop player
./player/run_player.sh

# Build Android APK (requires Flutter + Android SDK/NDK)
./player/build_android.sh --release

# Install on a connected Android device
adb install -r player/app/build/app/outputs/flutter-apk/app-release.apk
```

On Android, you can convert YouTube URLs to `.calf` directly on-device, toggle saving to `Downloads/CALF` or a custom folder in **Settings**, tap **Import** to add existing `.calf` files, or open `.calf` files directly from the Android Files app. See [player/README.md](player/README.md) for build options and environment variables.

## Command-line codec

The Rust codec can be used independently of the graphical app. From the project root:

```bash
cd codec
cargo build --release

# Encode WAV audio
./target/release/calf-codec encode input.wav output.calf --profile balanced --title "My Track"

# Decode CALF audio to WAV
./target/release/calf-codec decode output.calf restored.wav

# Show file metadata
./target/release/calf-codec info output.calf
```

The CLI also supports `set-meta` for editing metadata and `synth-bench` for its built-in synthetic audio benchmark. Run `./target/release/calf-codec help` to see the available commands.

## Project status and layout

- `app/` — Tkinter desktop app, conversion/server logic, and the local web app page.
- `codec/` — Rust `.calf` encoder, decoder, and command-line tools.
- `web/` — Browser UI served locally by `app/server.py`.
- `docs/` — Static project landing page and logo.
- `player/` — Flutter desktop & Android player backed by the Rust `calf_core` audio engine; see [player/README.md](player/README.md) and [ROADMAP.md](ROADMAP.md).
- `run.sh` — Builds the codec when needed and launches the desktop app.

## Technical details

The application pipeline downloads audio with `yt-dlp`, uses FFmpeg to convert it to stereo PCM WAV, then calls the Rust codec to encode `.calf`. The desktop app is written in Python with Tkinter; the browser UI is served locally by Python's standard HTTP server. User settings are stored in `config.json`, and generated audio is written to `output/` by default.

The codec is implemented in Rust and includes a windowed transform, psychoacoustic analysis, stereo coding, bandwidth reconstruction tools, and entropy coding. These internals and quality/size tradeoffs are evolving; see `codec/src/` for the implementation.

The `player/` app uses Flutter for its interface and a Rust FFI core (`calf_core`) for decoding and audio output on Linux desktop and Android. Remaining roadmap items include streaming decode, iOS packaging, and mobile background/lock-screen playback controls.
