//! Handler for the `screenshot` command.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::time::SystemTime;

use rv_api::{AreaField, StillForm, StillQuery};
use rv_engine::{
    CancellationToken, Capture, CaptureOptions, DEFAULT_JPEG_QUALITY, Error, ErrorKind,
    RenderedStill, Result, StillArea, StillFormat, StillOptions, capture_from_clip,
    default_still_name, format_for_path,
};

use crate::cli::ScreenshotArgs;
use crate::context::Context;
use crate::output::Output;

enum Destination {
    Stdout,
    File(PathBuf),
}

struct Prepared {
    options: StillOptions,
    destination: Destination,
}

fn prepare(args: &ScreenshotArgs, output: &Output) -> Result<Prepared> {
    let to_stdout = args
        .output
        .as_deref()
        .is_some_and(|path| path == Path::new("-"));
    if to_stdout && output.is_json() {
        return Err(Error::new(
            ErrorKind::Usage,
            "Cannot use --json together with -o -.",
        ));
    }

    let format = if let Some(arg) = args.format {
        StillFormat::from(arg)
    } else if let Some(path) = args.output.as_deref().filter(|p| *p != Path::new("-")) {
        if let Some(inferred) = format_for_path(path) {
            inferred
        } else if path.extension().is_some() {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "Unknown output extension for {}; use .png, .jpg, or .jpeg, or pass --format.",
                    path.display()
                ),
            ));
        } else {
            StillFormat::Png
        }
    } else {
        StillFormat::Png
    };

    if format == StillFormat::Png && args.quality.is_some() {
        return Err(Error::new(
            ErrorKind::Usage,
            "Option --quality is valid only with JPEG output.",
        ));
    }

    let quality = args.quality.unwrap_or(DEFAULT_JPEG_QUALITY);
    let area = if args.full_frame {
        StillArea::Full
    } else {
        StillArea::Active
    };

    let destination = if to_stdout {
        Destination::Stdout
    } else if let Some(path) = &args.output {
        Destination::File(path.clone())
    } else {
        Destination::File(PathBuf::from(default_still_name(format, SystemTime::now())))
    };

    Ok(Prepared {
        options: StillOptions {
            format,
            quality,
            area,
            width: args.width,
        },
        destination,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("still");
    let tmp_path = parent.join(format!(".{name}.tmp-{}", process::id()));

    if let Err(err) = fs::write(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::new(
            ErrorKind::Store,
            format!("cannot write {}: {err}", path.display()),
        ));
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::new(
            ErrorKind::Store,
            format!("cannot write {}: {err}", path.display()),
        ));
    }
    Ok(())
}

fn finish_rendered(
    mut rendered: RenderedStill,
    destination: Destination,
    output: &Output,
) -> Result<()> {
    match destination {
        Destination::Stdout => {
            output.raw(&rendered.bytes)?;
            rendered.view.path = None;
            output.result_stderr(&rendered.view);
            Ok(())
        }
        Destination::File(path) => {
            write_atomic(&path, &rendered.bytes)?;
            rendered.view.path = Some(path.to_string_lossy().into_owned());
            output.result(&rendered.view)
        }
    }
}

fn finish(capture: &Capture, prepared: Prepared, output: &Output) -> Result<()> {
    let rendered = capture.render(&prepared.options)?;
    finish_rendered(rendered, prepared.destination, output)
}

/// Run `screenshot --clip` with no config or token.
pub(crate) fn run_clip(args: ScreenshotArgs, output: &Output) -> Result<()> {
    let prepared = prepare(&args, output)?;
    let clip = args
        .clip
        .as_deref()
        .ok_or_else(|| Error::new(ErrorKind::Usage, "Option --clip is required."))?;
    let capture = capture_from_clip(clip, args.at)?;
    finish(&capture, prepared, output)
}

/// Run `screenshot` against a live device (or a clip when `--clip` is set).
pub(crate) async fn run(ctx: &Context, args: ScreenshotArgs, output: &Output) -> Result<()> {
    if args.clip.is_some() {
        return run_clip(args, output);
    }
    let prepared = prepare(&args, output)?;
    if let Some(client) = ctx.host(&args.target, output).await? {
        if !args.delay.is_zero() {
            tokio::select! {
                () = tokio::time::sleep(args.delay) => {}
                _ = tokio::signal::ctrl_c() => {
                    return Err(Error::new(ErrorKind::Failed, "interrupted"));
                }
            }
        }
        let query = StillQuery {
            format: Some(prepared.options.format),
            quality: (prepared.options.format == StillFormat::Jpeg)
                .then_some(prepared.options.quality),
            width: prepared.options.width,
            area: Some(match prepared.options.area {
                StillArea::Active => AreaField::Active,
                StillArea::Full => AreaField::Full,
            }),
            form: Some(StillForm::Json),
        };
        let (view, bytes) = client.screenshot(&query).await?;
        return finish_rendered(RenderedStill { bytes, view }, prepared.destination, output);
    }
    let target = ctx.media(&args.target, output).await?;
    let cancel = CancellationToken::new();
    let options = CaptureOptions {
        turn: args.turn.into(),
        delay: args.delay,
    };

    let capture_fut = target.capture(options, cancel.clone());
    tokio::pin!(capture_fut);

    let capture = tokio::select! {
        res = &mut capture_fut => res?,
        _ = tokio::signal::ctrl_c() => {
            cancel.cancel();
            capture_fut.await?
        }
    };
    finish(&capture, prepared, output)
}
