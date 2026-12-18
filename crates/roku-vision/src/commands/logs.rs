//! Handlers for `logs` and `console` streaming commands.

use std::future;
use std::io::{self, Write as _};
use std::num::NonZeroUsize;
use std::pin::pin;
use std::time::Duration;

use rv_api::ApiClient;
use rv_engine::logs::{LineSplitter, LogLine, LogSource};
use rv_engine::{Error, ErrorKind, Result};
use tokio::io::{AsyncBufReadExt as _, BufReader};

use crate::cli::{ConsoleArgs, LogsCommand, StreamArgs};
use crate::context::Context;
use crate::output::Output;

const HOST_LOG_PAGE_LIMIT: usize = 1000;
const HOST_LOG_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Run a `logs` subcommand.
pub(crate) async fn logs(ctx: &Context, command: LogsCommand, output: &Output) -> Result<()> {
    let (source, from_start, after, stream_args, target) = match command {
        LogsCommand::Firmware {
            from_start,
            after,
            stream,
            target,
        } => (LogSource::Firmware, from_start, after, stream, target),
        LogsCommand::Brightscript {
            after,
            stream,
            target,
        } => (LogSource::Brightscript, false, after, stream, target),
        LogsCommand::Scenegraph {
            after,
            stream,
            target,
        } => (LogSource::Scenegraph, false, after, stream, target),
        LogsCommand::Screensaver {
            after,
            stream,
            target,
        } => (LogSource::Screensaver, false, after, stream, target),
    };

    if let Some(client) = ctx.host(&target, output).await? {
        return logs_via_host(&client, source, from_start, after, stream_args, output).await;
    }
    if after.is_some() {
        return Err(Error::new(ErrorKind::Usage, "--after needs a session host"));
    }

    let control = ctx.control(&target, output).await?;
    let mut stream = control.logs(source, from_start).await?;
    let limit = stream_args.lines.map(NonZeroUsize::get);
    let mut count = 0usize;

    let mut deadline = pin!(async {
        match stream_args.duration {
            Some(duration) => tokio::time::sleep(duration).await,
            None => future::pending::<()>().await,
        }
    });
    let mut ctrl_c = pin!(tokio::signal::ctrl_c());
    let mut result = Ok(());

    loop {
        tokio::select! {
            _ = &mut ctrl_c => break,
            _ = &mut deadline => break,
            item = stream.next_line() => {
                match item {
                    Some(Ok(line)) => {
                        let write = if output.is_json() {
                            output.line(&line)
                        } else {
                            output.text_line(&line.text)
                        };
                        if let Err(err) = write {
                            result = Err(err);
                            break;
                        }
                        count += 1;
                        if limit.is_some_and(|max| count >= max) {
                            break;
                        }
                    }
                    Some(Err(err)) => {
                        result = Err(err);
                        break;
                    }
                    None => break,
                }
            }
        }
    }

    stream.close().await;
    result
}

async fn logs_via_host(
    client: &ApiClient,
    source: LogSource,
    from_start: bool,
    after: Option<u64>,
    stream_args: StreamArgs,
    output: &Output,
) -> Result<()> {
    let mut cursor = match after {
        Some(value) => value,
        None if source == LogSource::Firmware && from_start => 0,
        None => client.logs(source, None, 0).await?.next_cursor,
    };

    let limit = stream_args.lines.map(NonZeroUsize::get);
    let mut count = 0usize;
    let mut deadline = pin!(async {
        match stream_args.duration {
            Some(duration) => tokio::time::sleep(duration).await,
            None => future::pending::<()>().await,
        }
    });
    let mut ctrl_c = pin!(tokio::signal::ctrl_c());

    loop {
        let page = tokio::select! {
            _ = &mut ctrl_c => return Ok(()),
            _ = &mut deadline => return Ok(()),
            res = client.logs(source, Some(cursor), HOST_LOG_PAGE_LIMIT) => res?,
        };
        if page.dropped > 0 {
            let _ = writeln!(
                io::stderr(),
                "warning: dropped {} {} log lines",
                page.dropped,
                source.as_str()
            );
        }
        cursor = page.next_cursor;
        for entry in page.lines {
            let line = LogLine {
                source: source.as_str().to_owned(),
                port: source.port(),
                text: entry.text,
                cursor: Some(entry.cursor),
            };
            if output.is_json() {
                output.line(&line)?;
            } else {
                output.text_line(&line.text)?;
            }
            count += 1;
            if limit.is_some_and(|max| count >= max) {
                return Ok(());
            }
        }
        tokio::select! {
            _ = &mut ctrl_c => return Ok(()),
            _ = &mut deadline => return Ok(()),
            () = tokio::time::sleep(HOST_LOG_POLL_INTERVAL) => {}
        }
    }
}

/// Run the `console` command.
pub(crate) async fn console(ctx: &Context, args: ConsoleArgs, output: &Output) -> Result<()> {
    let control = ctx.control(&args.target, output).await?;
    let mut stream = control.console(args.port).await?;

    for text in &args.send {
        let mut payload = text.as_bytes().to_vec();
        payload.extend_from_slice(b"\r\n");
        if let Err(err) = stream.send(&payload).await {
            stream.close().await;
            return Err(err);
        }
    }

    let mut stdin_lines = args
        .stdin
        .then(|| BufReader::new(tokio::io::stdin()).lines());
    let limit = args.stream.lines.map(NonZeroUsize::get);
    let mut count = 0usize;
    let mut splitter = LineSplitter::new();

    let mut deadline = pin!(async {
        match args.stream.duration {
            Some(duration) => tokio::time::sleep(duration).await,
            None => future::pending::<()>().await,
        }
    });
    let mut ctrl_c = pin!(tokio::signal::ctrl_c());
    let mut result = Ok(());

    loop {
        tokio::select! {
            _ = &mut ctrl_c => break,
            _ = &mut deadline => break,
            stdin_item = async {
                match stdin_lines.as_mut() {
                    Some(lines) => lines.next_line().await,
                    None => future::pending().await,
                }
            }, if stdin_lines.is_some() => {
                match stdin_item {
                    Ok(Some(line)) => {
                        let mut payload = line.into_bytes();
                        payload.extend_from_slice(b"\r\n");
                        if let Err(err) = stream.send(&payload).await {
                            result = Err(err);
                            break;
                        }
                    }
                    Ok(None) | Err(_) => {
                        stdin_lines = None;
                    }
                }
            }
            item = stream.next_chunk() => {
                match item {
                    Some(Ok(chunk)) => {
                        let lines = splitter.push(&chunk);
                        if output.is_json() {
                            for text in lines {
                                let line = LogLine {
                                    source: String::from("console"),
                                    port: Some(args.port),
                                    text,
                                    cursor: None,
                                };
                                if let Err(err) = output.line(&line) {
                                    result = Err(err);
                                    break;
                                }
                                count += 1;
                                if limit.is_some_and(|max| count >= max) {
                                    break;
                                }
                            }
                            if result.is_err() || limit.is_some_and(|max| count >= max) {
                                break;
                            }
                        } else {
                            if let Err(err) = output.raw(&chunk) {
                                result = Err(err);
                                break;
                            }
                            count += lines.len();
                            if limit.is_some_and(|max| count >= max) {
                                break;
                            }
                        }
                    }
                    Some(Err(err)) => {
                        result = Err(err);
                        break;
                    }
                    None => break,
                }
            }
        }
    }

    if result.is_ok()
        && output.is_json()
        && limit.is_none_or(|max| count < max)
        && let Some(text) = splitter.finish()
    {
        let line = LogLine {
            source: String::from("console"),
            port: Some(args.port),
            text,
            cursor: None,
        };
        result = output.line(&line);
    }

    stream.close().await;
    result
}
