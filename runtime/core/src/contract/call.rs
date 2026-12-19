use core::convert::Infallible;
use core::fmt;

use crate::contract::RuntimeError;

/// A call's outcome on the **client** side: either a schema-declared error `E`
/// — the generated per-function error enum — or an infrastructure failure.
///
/// The generated provider trait method returns `Result<R, Fault<E>>` — a schema
/// error, or [`Fault::Internal`] for a failure the schema does not describe; it
/// cannot fabricate the transport-level arms of a [`RuntimeError`]. The client
/// stub returns `Result<R, CallError<E>>`, and a peer's [`Fault::Internal`]
/// arrives as [`RuntimeError::Provider`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError<E> {
    /// A schema error the peer raised.
    App(E),
    /// Transport, envelope, timeout, or an unrecognised remote error.
    Runtime(RuntimeError),
}

impl<E> CallError<E> {
    /// Convert the schema error, leaving a runtime error as it is: with the
    /// `From` impls generated code emits, `.map_app(Into::into)` widens a
    /// per-function error to its protocol's. A blanket `From` between
    /// `CallError`s would overlap `impl<T> From<T> for T`.
    pub fn map_app<F>(self, f: impl FnOnce(E) -> F) -> CallError<F> {
        match self {
            CallError::App(e) => CallError::App(f(e)),
            CallError::Runtime(e) => CallError::Runtime(e),
        }
    }
}

impl<E> From<RuntimeError> for CallError<E> {
    fn from(error: RuntimeError) -> Self {
        CallError::Runtime(error)
    }
}

/// A function with no `!` errors can only fail with a [`RuntimeError`], so
/// `?` takes its result straight into a `Result<_, RuntimeError>`.
impl From<CallError<Infallible>> for RuntimeError {
    fn from(error: CallError<Infallible>) -> Self {
        match error {
            CallError::App(never) => match never {},
            CallError::Runtime(e) => e,
        }
    }
}

/// Transparent: the inner error's message. `CallError` only says which of
/// the two it holds, and a `match` already shows that.
impl<E: fmt::Display> fmt::Display for CallError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::App(e) => e.fmt(f),
            CallError::Runtime(e) => e.fmt(f),
        }
    }
}

/// Transparent too: the `source` is the inner error's, not the inner error,
/// which a reporter would print twice, once here and once as the cause.
impl<E: core::error::Error + 'static> core::error::Error for CallError<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            CallError::App(e) => e.source(),
            CallError::Runtime(e) => e.source(),
        }
    }
}

/// A call's outcome on the **provider** side: either a schema-declared error
/// `E` — the generated per-function error enum — or a failure the schema says
/// nothing about.
///
/// The mirror of [`CallError`], and deliberately a separate type: a provider
/// has no transport, no timeout and no handshake to fail at, so it can raise
/// neither those arms of a [`RuntimeError`] nor one on the peer's behalf.
///
/// [`Internal`](Self::Internal) exists because a schema that declares no `!`
/// for a function still leaves the implementation able to fail — a dead
/// database, a poisoned lock. Before it, the only recourse was a panic. It
/// also means a generated error type is never the whole story: `E` may be
/// uninhabited (`Infallible`, for a function with no `!`) while
/// `Fault<E>` stays inhabited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault<E> {
    /// A schema error, declared with `!` and carried to the caller intact.
    App(E),
    /// A failure outside the schema. Carries nothing: there is no wire
    /// representation for arbitrary provider detail, and inventing one would
    /// leak an implementation's internals to every caller. Log it provider-side
    /// and let the caller see [`RuntimeError::Provider`].
    Internal,
}

impl<E> From<E> for Fault<E> {
    fn from(error: E) -> Self {
        Fault::App(error)
    }
}

#[cfg(all(test, feature = "alloc"))]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::string::ToString;

    #[derive(Debug, PartialEq)]
    struct TooLong;

    impl fmt::Display for TooLong {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("too long")
        }
    }

    impl core::error::Error for TooLong {}

    #[derive(Debug, PartialEq)]
    enum Wide {
        TooLong(TooLong),
    }

    impl From<TooLong> for Wide {
        fn from(e: TooLong) -> Self {
            Wide::TooLong(e)
        }
    }

    #[test]
    fn displays_the_inner_error() {
        assert_eq!(CallError::App(TooLong).to_string(), "too long");
        assert_eq!(
            CallError::<TooLong>::Runtime(RuntimeError::Timeout).to_string(),
            RuntimeError::Timeout.to_string(),
        );
    }

    #[test]
    fn source_is_the_inner_errors() {
        use core::error::Error;
        assert!(CallError::App(TooLong).source().is_none());
        assert!(CallError::<TooLong>::Runtime(RuntimeError::Busy)
            .source()
            .is_none());
    }

    #[test]
    fn question_mark_into_box_dyn_error() {
        fn call() -> Result<(), CallError<TooLong>> {
            Err(CallError::App(TooLong))
        }
        fn run() -> Result<(), Box<dyn core::error::Error>> {
            call()?;
            Ok(())
        }
        assert_eq!(run().unwrap_err().to_string(), "too long");
    }

    #[test]
    fn question_mark_into_runtime_error() {
        fn call() -> Result<u32, CallError<Infallible>> {
            Err(CallError::Runtime(RuntimeError::Busy))
        }
        fn run() -> Result<u32, RuntimeError> {
            Ok(call()?)
        }
        assert_eq!(run(), Err(RuntimeError::Busy));
    }

    #[test]
    fn map_app_widens_and_keeps_runtime() {
        let app: CallError<Wide> = CallError::App(TooLong).map_app(Into::into);
        assert_eq!(app, CallError::App(Wide::TooLong(TooLong)));
        let runtime: CallError<Wide> =
            CallError::<TooLong>::Runtime(RuntimeError::Busy).map_app(Into::into);
        assert_eq!(runtime, CallError::Runtime(RuntimeError::Busy));
    }
}
