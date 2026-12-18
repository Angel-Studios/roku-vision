//! The window launcher of Roku Vision for Windows. It starts `roku-vision` with no
//! console window.

#![forbid(unsafe_code)]
#![windows_subsystem = "windows"]

use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

/// The file name stem of the main program.
const PROGRAM_STEM: &str = "roku-vision";
/// The file name of the log file.
const LOG_FILE_NAME: &str = "roku-vision-window.log";
/// The Windows flag that prevents a new console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Start the main program in the same folder and return its exit code.
fn main() -> ExitCode {
    let log_file_path = log_path(&env::temp_dir());
    let mut log = File::create(&log_file_path).ok();

    let launcher = match env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            if let Some(file) = log.as_mut() {
                let _ = writeln!(
                    file,
                    "roku-vision-window: cannot start {PROGRAM_STEM}: {error}"
                );
            }
            return ExitCode::from(1);
        }
    };

    let program = program_path(&launcher);
    let mut command = child_command(&program, env::args_os().skip(1), log.as_ref());

    match command.status() {
        Ok(status) => ExitCode::from(exit_code(status)),
        Err(error) => {
            if let Some(file) = log.as_mut() {
                let _ = writeln!(
                    file,
                    "roku-vision-window: cannot start {}: {error}",
                    program.display()
                );
            }
            ExitCode::from(1)
        }
    }
}

/// The program path: `roku-vision` plus the executable suffix, in the folder of the launcher.
fn program_path(launcher: &Path) -> PathBuf {
    let file_name = format!("{PROGRAM_STEM}{}", env::consts::EXE_SUFFIX);
    launcher.with_file_name(file_name)
}

/// The log file path in the given temporary folder.
fn log_path(temp_dir: &Path) -> PathBuf {
    temp_dir.join(LOG_FILE_NAME)
}

/// The command for the child, with the arguments and the output to the log file.
fn child_command(
    program: &Path,
    args: impl IntoIterator<Item = OsString>,
    log: Option<&File>,
) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command.stdin(Stdio::null());

    let stdout = log
        .and_then(|file| file.try_clone().ok())
        .map_or_else(Stdio::null, Stdio::from);
    let stderr = log
        .and_then(|file| file.try_clone().ok())
        .map_or_else(Stdio::null, Stdio::from);
    command.stdout(stdout).stderr(stderr);

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    command
}

/// The exit code of the launcher from the status of the child.
fn exit_code(status: ExitStatus) -> u8 {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    /// Build a child status for a numeric exit code.
    #[cfg(unix)]
    fn status_with_code(code: u8) -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(i32::from(code) << 8)
    }

    /// Build a child status for a numeric exit code.
    #[cfg(windows)]
    fn status_with_code(code: u8) -> ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(u32::from(code))
    }

    #[test]
    fn program_path_is_sibling() {
        let launcher = Path::new("/a/b/roku-vision-window");
        let expected = PathBuf::from(format!("/a/b/roku-vision{}", env::consts::EXE_SUFFIX));
        assert_eq!(program_path(launcher), expected);
    }

    #[test]
    fn log_path_in_temp() {
        let temp_dir = Path::new("/tmp/rv-example");
        assert_eq!(
            log_path(temp_dir),
            PathBuf::from("/tmp/rv-example/roku-vision-window.log")
        );
    }

    #[test]
    fn child_command_keeps_args() {
        let program = Path::new("/a/b/roku-vision");
        let input = vec![
            OsString::from("open"),
            OsString::from("a b"),
            OsString::from("café"),
        ];
        let command = child_command(program, input.clone(), None);
        assert_eq!(command.get_program(), OsStr::new("/a/b/roku-vision"));
        let actual: Vec<&OsStr> = command.get_args().collect();
        let expected: Vec<&OsStr> = input.iter().map(OsString::as_os_str).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn exit_code_from_status() {
        assert_eq!(exit_code(status_with_code(0)), 0);
        assert_eq!(exit_code(status_with_code(3)), 3);

        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(exit_code(ExitStatus::from_raw(9)), 1);
        }
    }
}
