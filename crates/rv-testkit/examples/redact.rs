//! Redact recorded RCE API answers or Janus signaling records in a folder.
//!
//! Run with `cargo run -p rv-testkit --example redact -- <RAW_DIR> <OUT_DIR>`
//! or `cargo run -p rv-testkit --example redact -- --janus <RAW_DIR> <OUT_DIR>`.
#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use rv_testkit::redact::Redactor;

const USAGE: &str = "\
usage:
  redact <RAW_DIR> <OUT_DIR>
  redact --janus <RAW_DIR> <OUT_DIR>";

fn main() -> ExitCode {
    let args: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    let (janus, raw, out) = if args.len() == 2 && args[0].as_os_str() != OsStr::new("--janus") {
        (false, &args[0], &args[1])
    } else if args.len() == 3 && args[0].as_os_str() == OsStr::new("--janus") {
        (true, &args[1], &args[2])
    } else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };

    let mut redactor = Redactor::new();
    let result = if janus {
        redactor.redact_janus_dir(raw, out)
    } else {
        redactor.redact_dir(raw, out)
    };
    let report = match result {
        Ok(report) => report,
        Err(err) => {
            eprintln!("redact: {err}");
            return ExitCode::FAILURE;
        }
    };

    println!("files: {}", report.files);

    if report.findings.is_empty() {
        return ExitCode::SUCCESS;
    }

    for finding in &report.findings {
        eprintln!("{}: {}", finding.file, finding.reason);
    }
    if let Err(err) = fs::remove_dir_all(out) {
        eprintln!("redact: cannot remove {}: {err}", out.display());
    }
    ExitCode::FAILURE
}
