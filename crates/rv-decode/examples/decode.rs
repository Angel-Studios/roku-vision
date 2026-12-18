//! Decode an Annex-B H.264 file with the host decoder and print time statistics.
#![forbid(unsafe_code)]

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use rv_decode::{AccessUnitSplitter, Frame, is_keyframe, open_host};

struct Args {
    clip: PathBuf,
    framemd5: Option<PathBuf>,
    json: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut clip = None;
    let mut framemd5 = None;
    let mut json = false;

    let mut iter = env::args_os().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--json" {
            json = true;
        } else if arg == "--framemd5" {
            let value = iter
                .next()
                .ok_or_else(|| "Option --framemd5 needs a file path.".to_owned())?;
            framemd5 = Some(PathBuf::from(value));
        } else if arg == "-h" || arg == "--help" {
            return Err("Usage: decode <CLIP.h264> [--framemd5 <OUT>] [--json]".to_owned());
        } else if arg.to_string_lossy().starts_with('-') {
            return Err(format!("Unknown option: {}", arg.to_string_lossy()));
        } else if clip.is_none() {
            clip = Some(PathBuf::from(arg));
        } else {
            return Err(format!("Unexpected argument: {}", arg.to_string_lossy()));
        }
    }

    let clip =
        clip.ok_or_else(|| "Usage: decode <CLIP.h264> [--framemd5 <OUT>] [--json]".to_owned())?;
    Ok(Args {
        clip,
        framemd5,
        json,
    })
}

fn percentile_ms(sorted: &[f64], percent: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = sorted.len().saturating_mul(percent).div_ceil(100);
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

fn escape_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn record_frame(
    frame: &Frame,
    index: &mut usize,
    width: &mut u32,
    height: &mut u32,
    md5_out: &mut Option<String>,
) {
    *width = frame.width;
    *height = frame.height;
    if let Some(buf) = md5_out.as_mut() {
        let size = frame.y.len() + frame.u.len() + frame.v.len();
        let _ = writeln!(buf, "0, {index}, {index}, 1, {size}, {}", frame.md5_hex());
    }
    *index += 1;
}

fn run(args: &Args) -> Result<(), String> {
    let bytes = fs::read(&args.clip)
        .map_err(|err| format!("Cannot read {}: {err}", args.clip.display()))?;
    let mut decoder = open_host().map_err(|err| format!("Cannot open host decoder: {err}"))?;
    let info = decoder.info();

    let mut md5_out = args.framemd5.as_ref().map(|_| {
        String::from(
            "#format: frame checksums\n#version: 2\n#hash: MD5\n#stream#, dts, pts, duration, size, hash\n",
        )
    });

    let mut units = 0usize;
    let mut keyframes = 0usize;
    let mut frames = 0usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut unit_times_ms = Vec::new();

    let total_start = Instant::now();
    for unit in AccessUnitSplitter::new(&bytes) {
        units += 1;
        if is_keyframe(unit) {
            keyframes += 1;
        }
        let unit_start = Instant::now();
        let out = decoder
            .decode(unit)
            .map_err(|err| format!("Decode failed at unit {units}: {err}"))?;
        unit_times_ms.push(unit_start.elapsed().as_secs_f64() * 1000.0);
        for frame in &out {
            record_frame(frame, &mut frames, &mut width, &mut height, &mut md5_out);
        }
    }

    let flushed = decoder
        .flush()
        .map_err(|err| format!("Flush failed: {err}"))?;
    for frame in &flushed {
        record_frame(frame, &mut frames, &mut width, &mut height, &mut md5_out);
    }
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    if let (Some(path), Some(text)) = (&args.framemd5, &md5_out) {
        fs::write(path, text).map_err(|err| format!("Cannot write {}: {err}", path.display()))?;
    }

    unit_times_ms.sort_by(f64::total_cmp);
    let mean_ms = if unit_times_ms.is_empty() {
        0.0
    } else {
        unit_times_ms.iter().sum::<f64>() / unit_times_ms.len() as f64
    };
    let p50_ms = percentile_ms(&unit_times_ms, 50);
    let p95_ms = percentile_ms(&unit_times_ms, 95);
    let max_ms = unit_times_ms.last().copied().unwrap_or(0.0);
    let fps = if total_ms > 0.0 {
        frames as f64 / (total_ms / 1000.0)
    } else {
        0.0
    };

    if args.json {
        println!(
            "{{\"backend\":\"{}\",\"name\":\"{}\",\"units\":{units},\"keyframes\":{keyframes},\"frames\":{frames},\"width\":{width},\"height\":{height},\"decode_ms_mean\":{mean_ms:.3},\"decode_ms_p50\":{p50_ms:.3},\"decode_ms_p95\":{p95_ms:.3},\"decode_ms_max\":{max_ms:.3},\"total_ms\":{total_ms:.3},\"fps\":{fps:.2}}}",
            info.backend.as_str(),
            escape_json(&info.name),
        );
    } else {
        println!("backend: {}", info.backend.as_str());
        println!("name: {}", info.name);
        println!("units: {units}");
        println!("keyframes: {keyframes}");
        println!("frames: {frames}");
        println!("width: {width}");
        println!("height: {height}");
        println!("decode_ms_mean: {mean_ms:.3}");
        println!("decode_ms_p50: {p50_ms:.3}");
        println!("decode_ms_p95: {p95_ms:.3}");
        println!("decode_ms_max: {max_ms:.3}");
        println!("total_ms: {total_ms:.3}");
        println!("fps: {fps:.2}");
    }

    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    if let Err(msg) = run(&args) {
        eprintln!("{msg}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
