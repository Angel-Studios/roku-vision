//! Read a personal access token or a terminal confirmation from the user.

use std::io::{self, IsTerminal as _, Read as _, Write as _};
use std::path::Path;

use rv_engine::auth::read_token_file;
use rv_engine::{Error, ErrorKind, Result, Secret};

/// Read and trim a token from `token_file`, a hidden terminal prompt, or stdin.
pub(crate) fn read_token(token_file: Option<&Path>) -> Result<Secret> {
    if let Some(path) = token_file {
        return read_token_file(path);
    }

    let raw = if io::stdin().is_terminal() {
        rpassword::prompt_password("RCE token: ").map_err(|err| {
            Error::new(
                ErrorKind::Failed,
                format!("cannot read the token prompt: {err}"),
            )
        })?
    } else {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf).map_err(|err| {
            Error::new(
                ErrorKind::Failed,
                format!("cannot read the token from stdin: {err}"),
            )
        })?;
        buf
    };

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::new(ErrorKind::Usage, "the token must not be empty"));
    }
    Ok(Secret::new(trimmed))
}

/// Return `true` when both stdin and stderr are a terminal.
pub(crate) fn is_interactive() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Write `question` to stderr, read one line from stdin, and return `true` for `y` or `yes`.
pub(crate) fn confirm(question: &str) -> Result<bool> {
    let mut stderr = io::stderr();
    write!(stderr, "{question}")
        .and_then(|()| stderr.flush())
        .map_err(|err| {
            Error::new(
                ErrorKind::Failed,
                format!("cannot write the prompt to stderr: {err}"),
            )
        })?;
    let mut line = String::new();
    io::stdin().read_line(&mut line).map_err(|err| {
        Error::new(
            ErrorKind::Failed,
            format!("cannot read the prompt answer from stdin: {err}"),
        )
    })?;
    Ok(is_yes(&line))
}

fn is_yes(line: &str) -> bool {
    let answer = line.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

#[cfg(test)]
mod tests {
    use super::is_yes;

    #[test]
    fn is_yes_accepts_only_y_or_yes_in_any_case() {
        for accepted in ["y", "Y", "yes", "YES", "Yes", " y \n", "\tyes\r\n"] {
            assert!(is_yes(accepted), "expected true for {accepted:?}");
        }
        for rejected in ["", " ", "\n", "n", "no", "ye", "yeah", "y n", "1"] {
            assert!(!is_yes(rejected), "expected false for {rejected:?}");
        }
    }
}
