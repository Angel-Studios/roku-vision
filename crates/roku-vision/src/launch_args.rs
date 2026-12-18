//! Command-line argument filter for the binary.
//!
//! An old form of the Finder start of a macOS app gives an argument `-psn_<number>`.
//! `clap` refuses that argument, so this module removes it on macOS before the parse.

use std::env;
use std::ffi::OsString;

/// The command-line arguments with each `-psn_` argument removed on macOS.
pub(crate) fn args() -> impl Iterator<Item = OsString> {
    #[cfg(target_os = "macos")]
    {
        without_psn(env::args_os()).into_iter()
    }
    #[cfg(not(target_os = "macos"))]
    {
        env::args_os()
    }
}

/// Remove each argument that starts with `-psn_`. The first argument (the program
/// name) stays.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn without_psn(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut iter = args.into_iter();
    let Some(program) = iter.next() else {
        return Vec::new();
    };
    let mut kept = vec![program];
    kept.extend(iter.filter(|arg| !arg.as_encoded_bytes().starts_with(b"-psn_")));
    kept
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::without_psn;

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn psn_argument_removed() {
        assert_eq!(
            without_psn(os_args(&["roku-vision", "-psn_0_12345"])),
            os_args(&["roku-vision"]),
        );
    }

    #[test]
    fn other_arguments_kept() {
        let input = os_args(&["roku-vision", "open", "-p", "x"]);
        assert_eq!(without_psn(input.clone()), input);
    }

    #[test]
    fn program_name_kept() {
        let input = os_args(&["-psn_0_12345", "open"]);
        assert_eq!(without_psn(input.clone()), input);
    }
}
