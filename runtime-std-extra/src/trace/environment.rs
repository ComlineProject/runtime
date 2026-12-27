//! What whoever starts the process asks of its trace.

use std::ffi::{c_ulong, OsString};
use std::io;
use std::path::PathBuf;

/// Whether to record, and where.
const TRACE: &str = "COMLINE_TRACE";

/// What to call the program.
const NAME: &str = "COMLINE_TRACE_NAME";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Asked {
    Nothing,

    /// To record where the program does unless told otherwise.
    Recording,

    /// To record in this directory.
    RecordingIn(PathBuf),
}

pub(super) fn asked() -> io::Result<Asked> {
    read(variable(TRACE))
}

/// The program's name, when one is given.
pub(super) fn program() -> Option<String> {
    let name = variable(NAME)?.to_string_lossy().into_owned();
    Some(name).filter(|name| !name.is_empty())
}

fn read(value: Option<OsString>) -> io::Result<Asked> {
    let Some(value) = value else {
        return Ok(Asked::Nothing);
    };
    match value.to_str() {
        Some("" | "0") => return Ok(Asked::Nothing),
        Some("1") => return Ok(Asked::Recording),
        _ => {}
    }

    let directory = PathBuf::from(value);
    if directory.is_absolute() {
        return Ok(Asked::RecordingIn(directory));
    }
    // Recording nothing would look like a program that makes no calls.
    let message = format!("{TRACE} is {directory:?}, and takes 0, 1 or an absolute path");
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}

/// A variable, unless this process has rights that whoever started it doesn't: they
/// could make it write where they can't.
fn variable(name: &str) -> Option<OsString> {
    match has_more_rights() {
        true => None,
        false => std::env::var_os(name),
    }
}

/// Whether it's a setuid program or the like, as the system sees it.
fn has_more_rights() -> bool {
    const AT_SECURE: c_ulong = 23;

    extern "C" {
        fn getauxval(kind: c_ulong) -> c_ulong;
    }

    // SAFETY: it takes any number, and only reads what the system gave the process
    // when it started.
    unsafe { getauxval(AT_SECURE) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_says_whether_and_where() {
        let asked = |value: &str| read(Some(value.into())).unwrap();
        assert_eq!(read(None).unwrap(), Asked::Nothing);
        assert_eq!(asked(""), Asked::Nothing);
        assert_eq!(asked("0"), Asked::Nothing);
        assert_eq!(asked("1"), Asked::Recording);
        assert_eq!(asked("/run/shop"), Asked::RecordingIn("/run/shop".into()));
    }

    #[test]
    fn a_value_that_says_neither_is_an_error() {
        for value in ["yes", "true", "2", "run/shop", "./shop", " 1"] {
            let error = read(Some(value.into())).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{value}");
            assert!(error.to_string().contains(value), "{error}");
        }
    }
}
