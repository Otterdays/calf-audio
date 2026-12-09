use calf_codec::calf::{decode_calf, encode_calf, read_calf_info, read_calf_info_from_file, set_meta, Profile};
use calf_codec::wav::read_wav;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

#[cfg(target_os = "android")]
mod android_init {
    use jni::objects::JObject;
    use jni::JNIEnv;
    use std::sync::Once;

    static INIT: Once = Once::new();

    #[no_mangle]
    pub extern "system" fn Java_com_calfaudio_calf_1player_MainActivity_nativeInitAndroidContext(
        env: JNIEnv,
        _class: JObject,
        context: JObject,
    ) {
        INIT.call_once(|| {
            if let (Ok(vm), Ok(global_ctx)) = (env.get_java_vm(), env.new_global_ref(context)) {
                let vm_ptr = vm.get_java_vm_pointer() as *mut std::ffi::c_void;
                let ctx_ptr = global_ctx.as_raw() as *mut std::ffi::c_void;
                // Keep the global reference alive for the lifetime of the process.
                std::mem::forget(global_ctx);
                unsafe {
                    ndk_context::initialize_android_context(vm_ptr, ctx_ptr);
                }
            }
        });
    }
}

pub const STATE_STOPPED: u8 = 0;
pub const STATE_PLAYING: u8 = 1;
pub const STATE_PAUSED: u8 = 2;
pub const STATE_FINISHED: u8 = 3;

const FP_SHIFT: u32 = 16;
const FP_SCALE: f32 = 1.0 / ((1u32 << FP_SHIFT) as f32);
const FP_MASK: u64 = (1u64 << FP_SHIFT) - 1;

#[repr(C)]
pub struct CalfTrack {
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: usize,
    pub pcm: Vec<Vec<f32>>,
    pub title: CString,
    pub artist: CString,
}

struct SharedTrack {
    sample_rate: u32,
    channels: usize,
    frames: usize,
    pcm: Vec<Vec<f32>>,
}

struct PlaybackShared {
    track: Mutex<Option<Arc<SharedTrack>>>,
    state: AtomicU8,
    /// Current playback position in source track frames (scaled by 1 << 16 for accurate fractional resampling).
    pos_fp: AtomicU64,
    /// Incremented on every seek or track load so an in-flight audio callback never clobbers a concurrent seek/load.
    pos_gen: AtomicU64,
    volume_bits: AtomicU32,
    duration_sr: AtomicU32,
    duration_frames: AtomicUsize,
    last_error: Mutex<CString>,
}

impl PlaybackShared {
    fn new() -> Self {
        Self {
            track: Mutex::new(None),
            state: AtomicU8::new(STATE_STOPPED),
            pos_fp: AtomicU64::new(0),
            pos_gen: AtomicU64::new(0),
            volume_bits: AtomicU32::new(1.0f32.to_bits()),
            duration_sr: AtomicU32::new(44100),
            duration_frames: AtomicUsize::new(0),
            last_error: Mutex::new(CString::new("").unwrap()),
        }
    }

    fn set_error(&self, msg: &str) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = CString::new(msg.replace('\0', " ")).unwrap_or_else(|_| CString::new("error").unwrap());
        }
    }
}

enum AudioCmd {
    Play(mpsc::Sender<Result<(), String>>),
    Pause,
    Stop,
    Shutdown,
}

pub struct CalfPlayer {
    shared: Arc<PlaybackShared>,
    tx: mpsc::Sender<AudioCmd>,
    worker: Option<thread::JoinHandle<()>>,
}

fn build_output_stream(shared: Arc<PlaybackShared>) -> Result<Stream, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "No default audio output device found".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("Default output config error: {e}"))?;

    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let out_channels = config.channels as usize;
    let out_sr = config.sample_rate.0.max(1) as usize;

    let err_shared = shared.clone();
    let err_fn = move |err: cpal::StreamError| {
        err_shared.set_error(&format!("Audio stream error: {err}"));
    };

    let fill_f32 = move |data: &mut [f32], shared: &PlaybackShared| {
        if shared.state.load(Ordering::Acquire) != STATE_PLAYING {
            data.fill(0.0);
            return;
        }
        let track_opt = match shared.track.try_lock() {
            Ok(g) => g.clone(),
            Err(_) => {
                data.fill(0.0);
                return;
            }
        };
        let Some(track) = track_opt else {
            data.fill(0.0);
            return;
        };
        if track.frames == 0 || track.channels == 0 || out_channels == 0 {
            data.fill(0.0);
            return;
        }

        let gen_before = shared.pos_gen.load(Ordering::Acquire);
        let vol = f32::from_bits(shared.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 2.0);
        let step_fp = ((((track.sample_rate as u64) << FP_SHIFT) + (out_sr as u64 / 2)) / (out_sr as u64)).max(1);
        let max_fp = (track.frames as u64) << FP_SHIFT;
        let mut pos_fp = shared.pos_fp.load(Ordering::Relaxed);
        let mut finished = false;

        for frame in data.chunks_mut(out_channels) {
            if pos_fp >= max_fp {
                frame.fill(0.0);
                finished = true;
                continue;
            }
            let idx = (pos_fp >> FP_SHIFT) as usize;
            let frac = (pos_fp & FP_MASK) as f32 * FP_SCALE;
            let next_idx = (idx + 1).min(track.frames - 1);

            for (ch, sample_out) in frame.iter_mut().enumerate() {
                let src_ch = ch % track.channels;
                let s0 = track.pcm[src_ch][idx];
                let s1 = track.pcm[src_ch][next_idx];
                *sample_out = ((s0 + (s1 - s0) * frac) * vol).clamp(-1.0, 1.0);
            }
            pos_fp = pos_fp.saturating_add(step_fp);
        }

        // Only commit position/finished if no concurrent seek or track reload occurred.
        if shared.pos_gen.load(Ordering::Acquire) == gen_before {
            shared.pos_fp.store(pos_fp.min(max_fp), Ordering::Release);
            if finished {
                let _ = shared.state.compare_exchange(
                    STATE_PLAYING,
                    STATE_FINISHED,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            }
        }
    };

    let stream = match sample_format {
        SampleFormat::F32 => {
            let s = shared.clone();
            device.build_output_stream(
                &config,
                move |data: &mut [f32], _| fill_f32(data, &s),
                err_fn,
                None,
            )
        }
        SampleFormat::I16 => {
            let s = shared.clone();
            let mut scratch = Vec::<f32>::new();
            device.build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    scratch.resize(data.len(), 0.0);
                    fill_f32(&mut scratch, &s);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        *dst = (src * i16::MAX as f32) as i16;
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::I32 => {
            let s = shared.clone();
            let mut scratch = Vec::<f32>::new();
            device.build_output_stream(
                &config,
                move |data: &mut [i32], _| {
                    scratch.resize(data.len(), 0.0);
                    fill_f32(&mut scratch, &s);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        *dst = (src as f64 * i32::MAX as f64) as i32;
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let s = shared.clone();
            let mut scratch = Vec::<f32>::new();
            device.build_output_stream(
                &config,
                move |data: &mut [u16], _| {
                    scratch.resize(data.len(), 0.0);
                    fill_f32(&mut scratch, &s);
                    for (dst, &src) in data.iter_mut().zip(scratch.iter()) {
                        *dst = ((src * 0.5 + 0.5) * u16::MAX as f32) as u16;
                    }
                },
                err_fn,
                None,
            )
        }
        other => return Err(format!("Unsupported output sample format: {other:?}")),
    }
    .map_err(|e| format!("Failed to build output stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start output stream: {e}"))?;
    Ok(stream)
}

fn audio_worker(shared: Arc<PlaybackShared>, rx: mpsc::Receiver<AudioCmd>) {
    let mut active_stream: Option<Stream> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            AudioCmd::Play(reply) => {
                if active_stream.is_none() {
                    match build_output_stream(shared.clone()) {
                        Ok(stream) => {
                            active_stream = Some(stream);
                            let _ = reply.send(Ok(()));
                        }
                        Err(e) => {
                            shared.set_error(&e);
                            let _ = reply.send(Err(e));
                        }
                    }
                } else {
                    if let Some(ref s) = active_stream {
                        let _ = s.play();
                    }
                    let _ = reply.send(Ok(()));
                }
            }
            AudioCmd::Pause => {
                if let Some(ref s) = active_stream {
                    let _ = s.pause();
                }
            }
            AudioCmd::Stop => {
                active_stream = None;
            }
            AudioCmd::Shutdown => {
                drop(active_stream);
                break;
            }
        }
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// --- Memory helpers for FFI callers without package:ffi ---

#[no_mangle]
pub extern "C" fn calf_alloc(size: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(size.max(1));
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

#[no_mangle]
pub extern "C" fn calf_dealloc(ptr: *mut u8, size: usize) {
    if !ptr.is_null() {
        unsafe {
            let _ = Vec::from_raw_parts(ptr, 0, size.max(1));
        }
    }
}

#[no_mangle]
pub extern "C" fn calf_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

// --- Metadata probe (header-only, fast for library scanning) ---

#[no_mangle]
pub extern "C" fn calf_info_json(path: *const c_char) -> *mut c_char {
    if path.is_null() {
        return ptr::null_mut();
    }
    let path = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(s) => s,
        Err(_) => return ptr::null_mut(),
    };
    let info = match read_calf_info_from_file(path) {
        Ok(i) => i,
        Err(_) => return ptr::null_mut(),
    };
    let json = format!(
        "{{\"title\":{},\"artist\":{},\"album\":{},\"genre\":{},\"year\":{},\"track\":{},\"duration_secs\":{:.3},\"bitrate_kbps\":{:.2},\"sample_rate\":{},\"channels\":{},\"profile\":{},\"file_bytes\":{}}}",
        json_escape(&info.title),
        json_escape(&info.artist),
        json_escape(&info.album),
        json_escape(&info.genre),
        info.year,
        info.track,
        info.duration_secs,
        info.bitrate_kbps,
        info.sample_rate,
        info.channels,
        json_escape(info.profile.name()),
        info.file_bytes,
    );
    CString::new(json).map(|c| c.into_raw()).unwrap_or(ptr::null_mut())
}

// --- On-device WAV -> .calf encoder FFI ---

fn cstr_or_empty<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
    }
}

#[no_mangle]
pub extern "C" fn calf_encode_wav_file(
    wav_path: *const c_char,
    out_path: *const c_char,
    profile: *const c_char,
    title: *const c_char,
    artist: *const c_char,
    album: *const c_char,
    year: u16,
) -> *mut c_char {
    let err_json = |msg: &str| {
        let s = format!("{{\"ok\":false,\"error\":{}}}", json_escape(msg));
        CString::new(s).map(|c| c.into_raw()).unwrap_or(ptr::null_mut())
    };

    let wav_p = cstr_or_empty(wav_path);
    let out_p = cstr_or_empty(out_path);
    if wav_p.is_empty() || out_p.is_empty() {
        return err_json("Missing wav_path or out_path");
    }

    let prof = match Profile::from_str(cstr_or_empty(profile)) {
        Ok(p) => p,
        Err(_) => Profile::Balanced,
    };
    let title_s = cstr_or_empty(title);
    let artist_s = cstr_or_empty(artist);
    let album_s = cstr_or_empty(album);

    let wav = match read_wav(wav_p) {
        Ok(w) => w,
        Err(e) => return err_json(&e),
    };
    let frames = wav.samples.first().map(|v| v.len()).unwrap_or(0);
    let dur_secs = frames as f64 / wav.sample_rate.max(1) as f64;

    let raw = match encode_calf(&wav, prof, title_s) {
        Ok(b) => b,
        Err(e) => return err_json(&e),
    };
    let final_bytes = if !artist_s.is_empty() || !album_s.is_empty() || year > 0 {
        match set_meta(&raw, title_s, artist_s, album_s, "", year, 0) {
            Ok(b) => b,
            Err(e) => return err_json(&e),
        }
    } else {
        raw
    };

    if let Err(e) = std::fs::write(out_p, &final_bytes) {
        return err_json(&format!("Failed writing .calf file: {e}"));
    }

    let kbps = if dur_secs > 0.0 {
        (final_bytes.len() as f64 * 8.0) / (dur_secs * 1000.0)
    } else {
        0.0
    };
    let json = format!(
        "{{\"ok\":true,\"bytes\":{},\"duration_secs\":{:.3},\"bitrate_kbps\":{:.2}}}",
        final_bytes.len(),
        dur_secs,
        kbps
    );
    CString::new(json).map(|c| c.into_raw()).unwrap_or(ptr::null_mut())
}

// --- Stateful cpal Audio Player FFI ---

#[no_mangle]
pub extern "C" fn calf_player_new() -> *mut CalfPlayer {
    let shared = Arc::new(PlaybackShared::new());
    let (tx, rx) = mpsc::channel();
    let worker_shared = shared.clone();
    let worker = thread::spawn(move || audio_worker(worker_shared, rx));
    Box::into_raw(Box::new(CalfPlayer {
        shared,
        tx,
        worker: Some(worker),
    }))
}

#[no_mangle]
pub extern "C" fn calf_player_free(player: *mut CalfPlayer) {
    if player.is_null() {
        return;
    }
    let mut p = unsafe { Box::from_raw(player) };
    p.shared.state.store(STATE_STOPPED, Ordering::Relaxed);
    let _ = p.tx.send(AudioCmd::Shutdown);
    if let Some(h) = p.worker.take() {
        let _ = h.join();
    }
}

#[no_mangle]
pub extern "C" fn calf_player_load(player: *mut CalfPlayer, path: *const c_char) -> i32 {
    if player.is_null() || path.is_null() {
        return -1;
    }
    let p = unsafe { &*player };
    let path_str = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(s) => s,
        Err(e) => {
            p.shared.set_error(&format!("Invalid UTF-8 path: {e}"));
            return -1;
        }
    };
    let bytes = match std::fs::read(path_str) {
        Ok(b) => b,
        Err(e) => {
            p.shared.set_error(&format!("Failed reading file: {e}"));
            return -1;
        }
    };
    let wav = match decode_calf(&bytes) {
        Ok(w) => w,
        Err(e) => {
            p.shared.set_error(&format!("CALF decode failed: {e}"));
            return -1;
        }
    };
    let frames = wav.samples.first().map(|v| v.len()).unwrap_or(0);
    let channels = wav.samples.len();
    let sr = wav.sample_rate.max(1);
    let shared_track = Arc::new(SharedTrack {
        sample_rate: sr,
        channels,
        frames,
        pcm: wav.samples,
    });
    p.shared.pos_gen.fetch_add(1, Ordering::AcqRel);
    p.shared.state.store(STATE_STOPPED, Ordering::Release);
    p.shared.pos_fp.store(0, Ordering::Release);
    p.shared.duration_sr.store(sr, Ordering::Release);
    p.shared.duration_frames.store(frames, Ordering::Release);
    if let Ok(mut guard) = p.shared.track.lock() {
        *guard = Some(shared_track);
    }
    p.shared.set_error("");
    0
}

#[no_mangle]
pub extern "C" fn calf_player_play(player: *mut CalfPlayer) -> i32 {
    if player.is_null() {
        return -1;
    }
    let p = unsafe { &*player };
    let has_track = p.shared.track.lock().map(|g| g.is_some()).unwrap_or(false);
    if !has_track {
        p.shared.set_error("No track loaded");
        return -1;
    }
    if p.shared.state.load(Ordering::Acquire) == STATE_FINISHED {
        p.shared.pos_gen.fetch_add(1, Ordering::AcqRel);
        p.shared.pos_fp.store(0, Ordering::Release);
    }
    p.shared.state.store(STATE_PLAYING, Ordering::Release);
    let (rtx, rrx) = mpsc::channel();
    if p.tx.send(AudioCmd::Play(rtx)).is_err() {
        p.shared.state.store(STATE_STOPPED, Ordering::Release);
        p.shared.set_error("Audio worker unavailable");
        return -1;
    }
    match rrx.recv() {
        Ok(Ok(())) => 0,
        Ok(Err(_)) | Err(_) => {
            p.shared.state.store(STATE_STOPPED, Ordering::Release);
            -1
        }
    }
}

#[no_mangle]
pub extern "C" fn calf_player_pause(player: *mut CalfPlayer) -> i32 {
    if player.is_null() {
        return -1;
    }
    let p = unsafe { &*player };
    if p.shared.state.load(Ordering::Acquire) == STATE_PLAYING {
        p.shared.state.store(STATE_PAUSED, Ordering::Release);
        let _ = p.tx.send(AudioCmd::Pause);
    }
    0
}

#[no_mangle]
pub extern "C" fn calf_player_stop(player: *mut CalfPlayer) -> i32 {
    if player.is_null() {
        return -1;
    }
    let p = unsafe { &*player };
    p.shared.pos_gen.fetch_add(1, Ordering::AcqRel);
    p.shared.state.store(STATE_STOPPED, Ordering::Release);
    p.shared.pos_fp.store(0, Ordering::Release);
    let _ = p.tx.send(AudioCmd::Stop);
    0
}

#[no_mangle]
pub extern "C" fn calf_player_seek(player: *mut CalfPlayer, seconds: f64) -> i32 {
    if player.is_null() {
        return -1;
    }
    let p = unsafe { &*player };
    let sr = p.shared.duration_sr.load(Ordering::Acquire).max(1) as f64;
    let total = p.shared.duration_frames.load(Ordering::Acquire);
    let secs = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
    let target_frame = (secs * sr).round() as usize;
    let clamped = target_frame.min(total) as u64;
    p.shared.pos_gen.fetch_add(1, Ordering::AcqRel);
    p.shared.pos_fp.store(clamped << FP_SHIFT, Ordering::Release);
    if p.shared.state.load(Ordering::Acquire) == STATE_FINISHED && (clamped as usize) < total {
        p.shared.state.store(STATE_PAUSED, Ordering::Release);
    }
    0
}

#[no_mangle]
pub extern "C" fn calf_player_set_volume(player: *mut CalfPlayer, vol: f32) {
    if player.is_null() {
        return;
    }
    let p = unsafe { &*player };
    let v = if vol.is_finite() { vol.clamp(0.0, 2.0) } else { 1.0 };
    p.shared.volume_bits.store(v.to_bits(), Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn calf_player_state(player: *const CalfPlayer) -> u8 {
    if player.is_null() {
        return STATE_STOPPED;
    }
    let p = unsafe { &*player };
    p.shared.state.load(Ordering::Acquire)
}

#[no_mangle]
pub extern "C" fn calf_player_position_seconds(player: *const CalfPlayer) -> f64 {
    if player.is_null() {
        return 0.0;
    }
    let p = unsafe { &*player };
    let sr = p.shared.duration_sr.load(Ordering::Acquire).max(1) as f64;
    let frames = (p.shared.pos_fp.load(Ordering::Acquire) >> FP_SHIFT) as f64;
    frames / sr
}

#[no_mangle]
pub extern "C" fn calf_player_duration_seconds(player: *const CalfPlayer) -> f64 {
    if player.is_null() {
        return 0.0;
    }
    let p = unsafe { &*player };
    let sr = p.shared.duration_sr.load(Ordering::Relaxed).max(1) as f64;
    let frames = p.shared.duration_frames.load(Ordering::Relaxed) as f64;
    frames / sr
}

#[no_mangle]
pub extern "C" fn calf_player_last_error(player: *const CalfPlayer) -> *mut c_char {
    if player.is_null() {
        return ptr::null_mut();
    }
    let p = unsafe { &*player };
    let msg = p
        .shared
        .last_error
        .lock()
        .map(|g| g.to_string_lossy().into_owned())
        .unwrap_or_default();
    CString::new(msg).map(|c| c.into_raw()).unwrap_or(ptr::null_mut())
}

// --- Low-level track PCM FFI (kept for compatibility & streaming tools) ---

#[no_mangle]
pub extern "C" fn calf_load(path: *const c_char) -> *mut CalfTrack {
    if path.is_null() {
        return ptr::null_mut();
    }
    let path = match unsafe { CStr::from_ptr(path) }.to_str() {
        Ok(s) => s,
        Err(_) => return ptr::null_mut(),
    };
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(_) => return ptr::null_mut(),
    };
    let info = match read_calf_info(&bytes) {
        Ok(i) => i,
        Err(_) => return ptr::null_mut(),
    };
    let wav = match decode_calf(&bytes) {
        Ok(w) => w,
        Err(_) => return ptr::null_mut(),
    };
    let title = CString::new(info.title.clone()).unwrap_or_else(|_| CString::new("").unwrap());
    let artist = CString::new(info.artist.clone()).unwrap_or_else(|_| CString::new("").unwrap());
    let track = Box::new(CalfTrack {
        sample_rate: info.sample_rate,
        channels: info.channels as u32,
        frames: wav.samples.first().map(|v| v.len()).unwrap_or(0),
        pcm: wav.samples,
        title,
        artist,
    });
    Box::into_raw(track)
}

#[no_mangle]
pub extern "C" fn calf_free(track: *mut CalfTrack) {
    if !track.is_null() {
        unsafe {
            drop(Box::from_raw(track));
        }
    }
}

#[no_mangle]
pub extern "C" fn calf_sample_rate(track: *const CalfTrack) -> u32 {
    if track.is_null() { 0 } else { unsafe { (*track).sample_rate } }
}

#[no_mangle]
pub extern "C" fn calf_channels(track: *const CalfTrack) -> u32 {
    if track.is_null() { 0 } else { unsafe { (*track).channels } }
}

#[no_mangle]
pub extern "C" fn calf_frames(track: *const CalfTrack) -> usize {
    if track.is_null() { 0 } else { unsafe { (*track).frames } }
}

#[no_mangle]
pub extern "C" fn calf_title(track: *const CalfTrack) -> *const c_char {
    if track.is_null() { ptr::null() } else { unsafe { (*track).title.as_ptr() } }
}

#[no_mangle]
pub extern "C" fn calf_read(track: *const CalfTrack, channel: u32, offset: usize, out: *mut f32, frames: usize) -> usize {
    if track.is_null() || out.is_null() {
        return 0;
    }
    let track = unsafe { &*track };
    if channel as usize >= track.pcm.len() {
        return 0;
    }
    let ch = &track.pcm[channel as usize];
    if offset >= ch.len() {
        return 0;
    }
    let n = frames.min(ch.len() - offset);
    unsafe {
        std::slice::from_raw_parts_mut(out, n).copy_from_slice(&ch[offset..offset + n]);
    }
    n
}

#[no_mangle]
pub extern "C" fn calf_duration_seconds(track: *const CalfTrack) -> f64 {
    if track.is_null() {
        0.0
    } else {
        let t = unsafe { &*track };
        t.frames as f64 / t.sample_rate.max(1) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calf_codec::calf::{encode_calf, set_meta, Profile};
    use calf_codec::wav::WavData;

    #[test]
    fn test_ffi_probe_load_seek_and_state() {
        let sr = 44100u32;
        let n = sr as usize; // 1 second
        let l: Vec<f32> = (0..n).map(|i| 0.25 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin()).collect();
        let r = l.clone();
        let wav = WavData { sample_rate: sr, channels: 2, samples: vec![l, r] };
        let raw = encode_calf(&wav, Profile::Balanced, "Test Song").expect("encode failed");
        let encoded = set_meta(&raw, "Test Song", "Test Artist", "Test Album", "Electronic", 2026, 3).expect("set_meta failed");
        let tmp = std::env::temp_dir().join("calf_core_ffi_test.calf");
        std::fs::write(&tmp, &encoded).expect("write temp calf");

        let cpath = CString::new(tmp.to_str().unwrap()).unwrap();
        let json_ptr = calf_info_json(cpath.as_ptr());
        assert!(!json_ptr.is_null());
        let json_str = unsafe { CStr::from_ptr(json_ptr) }.to_str().unwrap().to_string();
        calf_free_string(json_ptr);
        assert!(json_str.contains("\"title\":\"Test Song\""), "json: {json_str}");
        assert!(json_str.contains("\"artist\":\"Test Artist\""), "json: {json_str}");
        assert!(json_str.contains("\"year\":2026"), "json: {json_str}");
        assert!(json_str.contains("\"track\":3"), "json: {json_str}");

        let player = calf_player_new();
        assert!(!player.is_null());
        assert_eq!(calf_player_state(player), STATE_STOPPED);
        assert_eq!(calf_player_load(player, cpath.as_ptr()), 0);
        let dur = calf_player_duration_seconds(player);
        assert!((dur - 1.0).abs() < 0.05, "unexpected duration: {dur}");
        assert_eq!(calf_player_seek(player, 0.5), 0);
        let pos = calf_player_position_seconds(player);
        assert!((pos - 0.5).abs() < 0.02, "unexpected pos after seek: {pos}");
        calf_player_set_volume(player, 0.75);
        assert_eq!(calf_player_stop(player), 0);
        assert_eq!(calf_player_position_seconds(player), 0.0);
        calf_player_free(player);

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn test_ffi_encode_wav_file() {
        use calf_codec::wav::write_wav;
        let sr = 44100u32;
        let n = (sr / 2) as usize;
        let l: Vec<f32> = (0..n).map(|i| 0.2 * (2.0 * std::f32::consts::PI * 330.0 * i as f32 / sr as f32).sin()).collect();
        let r = l.clone();
        let wav = WavData { sample_rate: sr, channels: 2, samples: vec![l, r] };
        let wav_path = std::env::temp_dir().join("calf_core_enc_test.wav");
        let out_path = std::env::temp_dir().join("calf_core_enc_test.calf");
        write_wav(&wav_path, &wav).expect("write wav");

        let c_wav = CString::new(wav_path.to_str().unwrap()).unwrap();
        let c_out = CString::new(out_path.to_str().unwrap()).unwrap();
        let c_prof = CString::new("balanced").unwrap();
        let c_title = CString::new("On Device Song").unwrap();
        let c_artist = CString::new("CALF Channel").unwrap();
        let c_album = CString::new("YouTube").unwrap();

        let res_ptr = calf_encode_wav_file(
            c_wav.as_ptr(),
            c_out.as_ptr(),
            c_prof.as_ptr(),
            c_title.as_ptr(),
            c_artist.as_ptr(),
            c_album.as_ptr(),
            2026,
        );
        assert!(!res_ptr.is_null());
        let res_str = unsafe { CStr::from_ptr(res_ptr) }.to_str().unwrap().to_string();
        calf_free_string(res_ptr);
        assert!(res_str.contains("\"ok\":true"), "res: {res_str}");

        let info_ptr = calf_info_json(c_out.as_ptr());
        assert!(!info_ptr.is_null());
        let info_str = unsafe { CStr::from_ptr(info_ptr) }.to_str().unwrap().to_string();
        calf_free_string(info_ptr);
        assert!(info_str.contains("\"title\":\"On Device Song\""), "info: {info_str}");
        assert!(info_str.contains("\"artist\":\"CALF Channel\""), "info: {info_str}");
        assert!(info_str.contains("\"year\":2026"), "info: {info_str}");

        let _ = std::fs::remove_file(&wav_path);
        let _ = std::fs::remove_file(&out_path);
    }
}
