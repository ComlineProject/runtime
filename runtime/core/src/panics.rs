/// Run a handler, or whatever else is the application's: `None` if it
/// panicked. The panic's message goes where the application's panic hook
/// sends it, before this returns.
///
/// Without `std`, or built with `panic = "abort"`, a panic isn't caught.
///
/// What the handler left half-changed stays so. That's the provider's to deal
/// with (`Dispatch`'s docs say it), as the runtime can't tell; the runtime's
/// own state isn't touched while a handler runs, other than by calls it makes,
/// which leave it whole.
#[inline(always)]
pub(crate) fn catch<R>(run: impl FnOnce() -> R) -> Option<R> {
    #[cfg(feature = "std")]
    return std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).ok();
    #[cfg(not(feature = "std"))]
    Some(run())
}
