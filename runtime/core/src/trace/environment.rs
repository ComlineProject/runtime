//! What whoever starts the process asks of its trace.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

/// The variable that says whether to record, and where.
pub(super) const TRACE: &str = "COMLINE_TRACE";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Asked {
    Nothing,

    /// To record where the program does unless told otherwise.
    Recording,

    /// To record in this directory.
    RecordingIn(PathBuf),
}

/// What [`TRACE`] asks for with `value`.
pub(super) fn asked(value: Option<OsString>) -> io::Result<Asked> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_says_whether_and_where() {
        let given = |value: &str| asked(Some(value.into())).unwrap();
        assert_eq!(asked(None).unwrap(), Asked::Nothing);
        assert_eq!(given(""), Asked::Nothing);
        assert_eq!(given("0"), Asked::Nothing);
        assert_eq!(given("1"), Asked::Recording);

        let directory = std::env::temp_dir();
        let value = Some(directory.clone().into());
        assert_eq!(asked(value).unwrap(), Asked::RecordingIn(directory));
    }

    #[test]
    fn a_value_that_says_neither_is_an_error() {
        for value in ["yes", "true", "2", "run/shop", "./shop", " 1"] {
            let error = asked(Some(value.into())).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{value}");
            assert!(error.to_string().contains(value), "{error}");
        }
    }
}
