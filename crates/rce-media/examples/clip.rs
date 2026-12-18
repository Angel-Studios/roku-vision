//! Command-line tool for `.rvclip` files: `stats`, `trim`, `annexb`, and `ogg`.
#![forbid(unsafe_code)]

use std::env;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use rce_media::{
    AssemblerConfig, assemble_clip, clip_stats, read_clip, trim, write_clip, write_ogg_opus,
};

const USAGE: &str = "\
Usage:
  clip stats <CLIP>
  clip trim <IN> <OUT> --start <TIME> --length <TIME>
  clip annexb <CLIP> <OUT.h264>
  clip ogg <CLIP> <OUT.opus>

TIME accepts <n>s and <n>ms.";

enum RunError {
    Usage(String),
    Failed(String),
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        if args.is_empty() {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(RunError::Usage(msg)) => {
            eprintln!("error: {msg}\n{USAGE}");
            ExitCode::from(2)
        }
        Err(RunError::Failed(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<(), RunError> {
    match args[0].as_str() {
        "stats" => cmd_stats(&args[1..]),
        "trim" => cmd_trim(&args[1..]),
        "annexb" => cmd_annexb(&args[1..]),
        "ogg" => cmd_ogg(&args[1..]),
        other => Err(RunError::Usage(format!("unknown subcommand: {other}"))),
    }
}

fn cmd_stats(args: &[String]) -> Result<(), RunError> {
    let [path] = args else {
        return Err(RunError::Usage("stats takes one path".to_owned()));
    };
    let (header, records) =
        read_clip(Path::new(path)).map_err(|err| RunError::Failed(err.to_string()))?;
    let stats = clip_stats(&header, &records);
    let json =
        serde_json::to_string_pretty(&stats).map_err(|err| RunError::Failed(err.to_string()))?;
    println!("{json}");
    Ok(())
}

fn cmd_trim(args: &[String]) -> Result<(), RunError> {
    if args.len() != 6 {
        return Err(RunError::Usage(
            "trim takes <IN> <OUT> --start <TIME> --length <TIME>".to_owned(),
        ));
    }
    let input = &args[0];
    let output = &args[1];
    let mut start: Option<Duration> = None;
    let mut length: Option<Duration> = None;

    let mut idx = 2;
    while idx < args.len() {
        let flag = args[idx].as_str();
        let value = &args[idx + 1];
        let parsed = parse_time(value)?;
        match flag {
            "--start" if start.is_none() => start = Some(parsed),
            "--length" if length.is_none() => length = Some(parsed),
            _ => return Err(RunError::Usage(format!("unexpected option: {flag}"))),
        }
        idx += 2;
    }

    let (Some(start), Some(length)) = (start, length) else {
        return Err(RunError::Usage(
            "trim requires --start and --length".to_owned(),
        ));
    };

    let (header, records) =
        read_clip(Path::new(input)).map_err(|err| RunError::Failed(err.to_string()))?;
    let trimmed = trim(&records, start, length);
    write_clip(Path::new(output), &header, &trimmed)
        .map_err(|err| RunError::Failed(err.to_string()))
}

fn cmd_annexb(args: &[String]) -> Result<(), RunError> {
    let [input, output] = args else {
        return Err(RunError::Usage("annexb takes <CLIP> <OUT.h264>".to_owned()));
    };
    let (_header, records) =
        read_clip(Path::new(input)).map_err(|err| RunError::Failed(err.to_string()))?;
    let (units, _audio, _stats) = assemble_clip(&records, AssemblerConfig::default());
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|err| RunError::Failed(err.to_string()))?;
    let mut writer = BufWriter::new(file);
    for unit in units {
        writer
            .write_all(&unit.data)
            .map_err(|err| RunError::Failed(err.to_string()))?;
    }
    writer
        .flush()
        .map_err(|err| RunError::Failed(err.to_string()))
}

fn cmd_ogg(args: &[String]) -> Result<(), RunError> {
    let [input, output] = args else {
        return Err(RunError::Usage("ogg takes <CLIP> <OUT.opus>".to_owned()));
    };
    let (_header, records) =
        read_clip(Path::new(input)).map_err(|err| RunError::Failed(err.to_string()))?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .map_err(|err| RunError::Failed(err.to_string()))?;
    let mut writer = BufWriter::new(file);
    write_ogg_opus(&records, &mut writer).map_err(|err| RunError::Failed(err.to_string()))?;
    writer
        .flush()
        .map_err(|err| RunError::Failed(err.to_string()))
}

fn parse_time(text: &str) -> Result<Duration, RunError> {
    if let Some(ms) = text.strip_suffix("ms") {
        let value: u64 = ms
            .parse()
            .map_err(|_| RunError::Usage(format!("invalid time: {text}")))?;
        return Ok(Duration::from_millis(value));
    }
    if let Some(secs) = text.strip_suffix('s') {
        let value: u64 = secs
            .parse()
            .map_err(|_| RunError::Usage(format!("invalid time: {text}")))?;
        return Ok(Duration::from_secs(value));
    }
    Err(RunError::Usage(format!(
        "time must end with s or ms: {text}"
    )))
}
