//! Compare two PNG stills of the same size and print one JSON line.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use rv_decode::{RgbaImage, decode_png_rgba};

fn load_png(path: &Path) -> Result<RgbaImage, String> {
    let bytes = fs::read(path).map_err(|err| format!("Cannot read {}: {err}", path.display()))?;
    let (image, _text) = decode_png_rgba(&bytes)
        .map_err(|err| format!("Cannot decode {}: {err}", path.display()))?;
    Ok(image)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 2 {
        eprintln!("Usage: stilldiff <A.png> <B.png>");
        return ExitCode::from(2);
    }

    let a = match load_png(Path::new(&args[0])) {
        Ok(img) => img,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    let b = match load_png(Path::new(&args[1])) {
        Ok(img) => img,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    if a.width != b.width || a.height != b.height {
        eprintln!(
            "Image sizes differ: {}x{} and {}x{}.",
            a.width, a.height, b.width, b.height
        );
        return ExitCode::from(1);
    }

    let mut abs_sum = 0u64;
    let mut changed = 0u64;
    for (pa, pb) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0.iter())
    {
        let dr = pa[0].abs_diff(pb[0]);
        let dg = pa[1].abs_diff(pb[1]);
        let db = pa[2].abs_diff(pb[2]);
        abs_sum += u64::from(dr) + u64::from(dg) + u64::from(db);
        if dr > 32 || dg > 32 || db > 32 {
            changed += 1;
        }
    }

    let pixels = f64::from(a.width) * f64::from(a.height);
    let mean_abs_diff = if pixels > 0.0 {
        abs_sum as f64 / (pixels * 3.0)
    } else {
        0.0
    };
    let changed_fraction = if pixels > 0.0 {
        changed as f64 / pixels
    } else {
        0.0
    };

    println!(
        "{{\"width\":{},\"height\":{},\"mean_abs_diff\":{mean_abs_diff:.6},\"changed_fraction\":{changed_fraction:.6}}}",
        a.width, a.height
    );
    ExitCode::SUCCESS
}
