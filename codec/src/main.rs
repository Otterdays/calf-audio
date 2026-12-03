use calf_codec::{bench, calf, wav};

use std::env;
use std::fs;
use std::io;
use std::path::Path;
use std::process;
use std::time::Instant;

use calf::{decode_calf, encode_calf, read_bytes, read_calf_info, read_calf_info_from_file, write_bytes, Profile};
use wav::{read_wav, write_wav, write_wav_to_writer};

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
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

fn write_bytes_atomic(path: &str, bytes: &[u8]) -> Result<(), String> {
    let p = Path::new(path);
    let tmp = p.with_extension("calf.tmp");
    if write_bytes(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, p).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    write_bytes(p, bytes)
}

fn print_usage() {
    eprintln!(
        "Compact Audio Listening Format (CALF v2) Codec\n\
         Usage:\n\
           calf-codec encode <input.wav> <output.calf> [--profile ultra|balanced|studio] [--title \"...\"]\n\
           calf-codec decode <input.calf> <output.wav | ->\n\
           calf-codec info   <input.calf>\n\
           calf-codec set-meta <input.calf> <output.calf> [--title \"...\"] [--artist \"...\"] [--album \"...\"] [--genre \"...\"] [--year N] [--track N]\n\
           calf-codec synth-bench\n"
    );
}

fn run_synth_bench() -> Result<(), String> {
    let sr = 44100u32;
    let dur = 10usize;
    let music = bench::music_signal(sr, dur);
    let (trans, onsets) = bench::transient_signal(sr, dur);
    let mp3_128_bytes = (128_000 / 8) * dur;
    for (name, wav, ons) in [("music", &music, None), ("transients", &trans, Some(onsets.as_slice()))] {
        println!("=== {name}: {dur}s 44.1kHz stereo | 128k MP3 ref {mp3_128_bytes} bytes ===");
        for profile in [Profile::Ultra, Profile::Balanced, Profile::Studio] {
            let t0 = Instant::now();
            let encoded = encode_calf(wav, profile, "bench")?;
            let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            let decoded = decode_calf(&encoded)?;
            let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;
            let m = bench::measure(wav, &decoded, ons);
            let kbps = (encoded.len() as f64 * 8.0) / (dur as f64 * 1000.0);
            let pe = m.pre_echo_db.map(|v| format!(" | pre-echo {v:>6.1} dB")).unwrap_or_default();
            println!(
                "  [{:<8}] {:>7} B {:>5.1} kbps ({:>+5.1}% vs MP3-128) | SNR {:>5.2} | segSNR {:>5.2} | band err {:>4.2} dB{} | enc {:>5.1}ms dec {:>5.1}ms",
                profile.name(), encoded.len(), kbps, -100.0 * (1.0 - encoded.len() as f64 / mp3_128_bytes as f64),
                m.snr_db, m.seg_snr_db, m.band_err_db, pe, enc_ms, dec_ms
            );
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        process::exit(1);
    }

    let res = match args[1].as_str() {
        "encode" => {
            if args.len() < 4 {
                print_usage();
                process::exit(1);
            }
            let input = &args[2];
            let output = &args[3];
            let mut profile = Profile::Balanced;
            let mut title = String::new();
            let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "--profile" | "-p" if i + 1 < args.len() => {
                        match Profile::from_str(&args[i + 1]) {
                            Ok(p) => profile = p,
                            Err(e) => {
                                eprintln!("Error: {e}");
                                process::exit(1);
                            }
                        }
                        i += 2;
                    }
                    "--title" | "-t" if i + 1 < args.len() => {
                        title = args[i + 1].clone();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let t0 = Instant::now();
            read_wav(input).and_then(|wav| {
                let encoded = encode_calf(&wav, profile, &title)?;
                write_bytes(output, &encoded)?;
                let info = read_calf_info(&encoded)?;
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                println!(
                    "{{\"bytes\":{},\"bitrate_kbps\":{:.2},\"duration_secs\":{:.3},\"sample_rate\":{},\"channels\":{},\"profile\":\"{}\",\"encode_ms\":{:.1}}}",
                    info.file_bytes, info.bitrate_kbps, info.duration_secs, info.sample_rate, info.channels, info.profile.name(), ms
                );
                Ok(())
            })
        }
        "decode" => {
            if args.len() < 4 {
                print_usage();
                process::exit(1);
            }
            let input = &args[2];
            let output = &args[3];
            read_bytes(input).and_then(|bytes| {
                let wav = decode_calf(&bytes)?;
                if output == "-" {
                    let stdout = io::stdout();
                    let mut handle = stdout.lock();
                    write_wav_to_writer(&mut handle, &wav)
                } else {
                    write_wav(output, &wav)
                }
            })
        }
        "info" => {
            if args.len() < 3 {
                print_usage();
                process::exit(1);
            }
            read_calf_info_from_file(&args[2]).map(|info| {
                println!(
                    "{{\"bytes\":{},\"bitrate_kbps\":{:.2},\"duration_secs\":{:.3},\"sample_rate\":{},\"channels\":{},\"profile\":{},\"title\":{},\"artist\":{},\"album\":{},\"genre\":{},\"year\":{},\"track\":{}}}",
                    info.file_bytes,
                    info.bitrate_kbps,
                    info.duration_secs,
                    info.sample_rate,
                    info.channels,
                    json_escape(info.profile.name()),
                    json_escape(&info.title),
                    json_escape(&info.artist),
                    json_escape(&info.album),
                    json_escape(&info.genre),
                    info.year,
                    info.track
                );
            })
        }
        "set-meta" => {
            if args.len() < 4 {
                print_usage();
                process::exit(1);
            }
            let input = args[2].clone();
            let output = args[3].clone();
            let mut title_o: Option<String> = None;
            let mut artist_o: Option<String> = None;
            let mut album_o: Option<String> = None;
            let mut genre_o: Option<String> = None;
            let mut year_o: Option<u16> = None;
            let mut track_o: Option<u16> = None;
            let mut parse_err: Option<String> = None;
            let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "--title" | "-t" if i + 1 < args.len() => { title_o = Some(args[i + 1].clone()); i += 2; }
                    "--artist" | "-a" if i + 1 < args.len() => { artist_o = Some(args[i + 1].clone()); i += 2; }
                    "--album" if i + 1 < args.len() => { album_o = Some(args[i + 1].clone()); i += 2; }
                    "--genre" | "-g" if i + 1 < args.len() => { genre_o = Some(args[i + 1].clone()); i += 2; }
                    "--year" if i + 1 < args.len() => {
                        let s = args[i + 1].trim();
                        if s.is_empty() {
                            year_o = Some(0);
                        } else {
                            match s.parse::<u16>() {
                                Ok(v) => year_o = Some(v),
                                Err(_) => parse_err = Some(format!("Invalid --year value: '{}'", s)),
                            }
                        }
                        i += 2;
                    }
                    "--track" if i + 1 < args.len() => {
                        let s = args[i + 1].trim();
                        if s.is_empty() {
                            track_o = Some(0);
                        } else {
                            match s.parse::<u16>() {
                                Ok(v) => track_o = Some(v),
                                Err(_) => parse_err = Some(format!("Invalid --track value: '{}'", s)),
                            }
                        }
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            if let Some(err) = parse_err {
                Err(err)
            } else {
                read_bytes(&input).and_then(|bytes| {
                    let info = read_calf_info(&bytes)?;
                    let title = title_o.unwrap_or(info.title);
                    let artist = artist_o.unwrap_or(info.artist);
                    let album = album_o.unwrap_or(info.album);
                    let genre = genre_o.unwrap_or(info.genre);
                    let year = year_o.unwrap_or(info.year);
                    let track = track_o.unwrap_or(info.track);
                    let out = calf::set_meta(&bytes, &title, &artist, &album, &genre, year, track)?;
                    write_bytes_atomic(&output, &out)?;
                    let new_info = read_calf_info(&out)?;
                    println!(
                        "{{\"bytes\":{},\"bitrate_kbps\":{:.2},\"title\":{},\"artist\":{},\"album\":{},\"genre\":{},\"year\":{},\"track\":{}}}",
                        new_info.file_bytes,
                        new_info.bitrate_kbps,
                        json_escape(&new_info.title),
                        json_escape(&new_info.artist),
                        json_escape(&new_info.album),
                        json_escape(&new_info.genre),
                        new_info.year,
                        new_info.track
                    );
                    Ok(())
                })
            }
        }
        "synth-bench" => run_synth_bench(),
        _ => {
            print_usage();
            process::exit(1);
        }
    };

    if let Err(e) = res {
        eprintln!("Error: {e}");
        process::exit(1);
    }
}
