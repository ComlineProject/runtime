use crate::contract::ConnectionId;

use super::{Observation, Observer};

/// What observes a connection that names no observer: in debug builds what
/// [`FromEnv`](super::FromEnv) does, and in release builds nothing.
///
/// Setting an observer replaces it in every build, `()` for none. It's the same type
/// in all of them, so code that names it, or leaves it out, compiles in each. In
/// release builds there's nothing in it, and a connection costs what it does with
/// `()`. So it is without `std`, which `FromEnv` needs.
#[derive(Debug, Default)]
pub struct DefaultObserver {
    #[cfg(all(feature = "std", debug_assertions))]
    from_env: super::FromEnv,
}

impl Observer for DefaultObserver {
    const EVENTS: bool = cfg!(all(feature = "std", debug_assertions));

    #[inline(always)]
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        #[cfg(all(feature = "std", debug_assertions))]
        self.from_env.observe(connection, observation);
        #[cfg(not(all(feature = "std", debug_assertions)))]
        let _ = (connection, observation);
    }
}
