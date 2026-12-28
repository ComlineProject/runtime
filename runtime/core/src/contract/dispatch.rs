use crate::contract::{BufMut, Peer, RuntimeError, WireFormat};

/// How a call is addressed on the wire.
///
/// `Id` is the compact form — a function's position in its protocol's
/// declaration order, which is append-only. `Named` is for name-oriented
/// envelopes (JSON-RPC) and diagnostics; the `&'static str` comes from generated
/// `calls_names()`, never an owned `String`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Id(u16),
    Named(&'static str),
}

impl Kind {
    /// Resolve to a position in `calls` — a protocol's `calls_names()`, in
    /// declaration order. `Id(n)` is that position directly; `Named(s)` is
    /// looked up. `None` if out of range or not found — a generated dispatcher
    /// maps that to [`RuntimeError::UnknownCall`].
    pub fn resolve(&self, calls: &[&str]) -> Option<usize> {
        match self {
            Kind::Id(id) => {
                let idx = *id as usize;
                (idx < calls.len()).then_some(idx)
            }
            Kind::Named(name) => calls.iter().position(|c| c == name),
        }
    }
}

/// What a dispatched call produced. Envelope-agnostic: the dispatcher calls
/// [`ok`](Reply::ok), [`err`](Reply::err), [`fault`](Reply::fault) or
/// [`failed`](Reply::failed) exactly once, or, for a one-way call, none of
/// them or [`dropped`](Reply::dropped). The envelope then wraps the
/// accumulated body.
pub struct Reply<'a> {
    body: &'a mut dyn BufMut,
    outcome: OutcomeKind,
    error: Option<RuntimeError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeKind {
    /// One-way — nothing written, no response frame.
    None,
    /// A success payload was written.
    Ok,
    /// A schema error `body` was written, keyed by ordinal `id`.
    Err(u16),
    /// The provider failed outside the schema. Nothing was written — a fault
    /// carries no body.
    Fault,
}

impl<'a> Reply<'a> {
    pub fn new(body: &'a mut dyn BufMut) -> Self {
        Self {
            body,
            outcome: OutcomeKind::None,
            error: None,
        }
    }

    /// Record a success: `payload` is the serialised return value.
    pub fn ok(&mut self, payload: &[u8]) {
        self.body.put_slice(payload);
        self.outcome = OutcomeKind::Ok;
    }

    /// Record a raised schema error: `body` is the serialised error struct,
    /// `id` its schema-global ordinal.
    pub fn err(&mut self, id: u16, body: &[u8]) {
        self.body.put_slice(body);
        self.outcome = OutcomeKind::Err(id);
    }

    /// Record a failure the schema does not describe — the provider returned
    /// [`Fault::Internal`](crate::contract::Fault::Internal), or the dispatcher
    /// itself could not complete the call. Writes no body.
    pub fn fault(&mut self) {
        self.outcome = OutcomeKind::Fault;
    }

    /// Record that the call failed before its handler ran, for `error`: its
    /// params didn't decode, say. The caller hears a [`fault`](Self::fault);
    /// `error` stays on this side, for an
    /// [`Observer`](crate::observe::Observer).
    pub fn failed(&mut self, error: RuntimeError) {
        self.outcome = OutcomeKind::Fault;
        self.error = Some(error);
    }

    /// [`failed`](Self::failed), for a one-way call: nothing is sent. The
    /// caller of any other call would wait for a reply that isn't coming.
    pub fn dropped(&mut self, error: RuntimeError) {
        self.error = Some(error);
    }

    pub fn outcome(&self) -> OutcomeKind {
        self.outcome
    }

    /// Why the call [`failed`](Self::failed) or was
    /// [`dropped`](Self::dropped), if it was.
    pub fn error(&self) -> Option<RuntimeError> {
        self.error
    }
}

/// The provider side of a protocol: given an inbound call and its encoded
/// params, run the user's handler and record the outcome on `reply`.
///
/// Sync — no boxed futures on the `no_std` path. An async server layer wraps
/// this behind the `std` feature. The generated `<Proto>Dispatcher` implements
/// it; [`Server`](crate::serve::Server) holds one and routes inbound frames
/// to it.
///
/// **A handler that panics** fails its own call: the caller hears a fault, and
/// the connection goes on. The provider is called again after it, so what a
/// panic can leave half-changed is the provider's to guard: a `Mutex` does, by
/// refusing the next lock. It takes `std`; without it, or built with
/// `panic = "abort"`, a panic isn't caught.
pub trait Dispatch {
    /// The protocol's function names, in declaration order — so a name-oriented
    /// envelope's method name can be resolved to an ordinal. The generated
    /// dispatcher returns its `<PROTO>_CALLS` constant.
    fn calls(&self) -> &'static [&'static str];

    fn dispatch<W: WireFormat>(
        &self,
        call: Kind,
        params: &[u8],
        format: &W,
        reply: &mut Reply,
    ) -> Result<(), RuntimeError>;

    /// [`dispatch`](Self::dispatch) on a
    /// [`Connection`](crate::connection::Connection), with a handle to the
    /// peer that made the call, so a handler can call it back (the peer
    /// keeps being served while this side waits). The format is the peer's,
    /// [`Peer::format`]. The default ignores the peer.
    fn dispatch_with<P: Peer>(
        &self,
        call: Kind,
        params: &[u8],
        reply: &mut Reply,
        peer: &mut P,
    ) -> Result<(), RuntimeError> {
        self.dispatch(call, params, peer.format(), reply)
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, OutcomeKind, Reply};
    use crate::contract::{RuntimeError, SerializationCause, SliceBuf};

    const CALLS: &[&str] = &["send", "history", "notify"];

    #[test]
    fn id_resolves_by_position() {
        assert_eq!(Kind::Id(0).resolve(CALLS), Some(0));
        assert_eq!(Kind::Id(2).resolve(CALLS), Some(2));
        assert_eq!(Kind::Id(3).resolve(CALLS), None);
    }

    #[test]
    fn named_resolves_by_lookup() {
        assert_eq!(Kind::Named("history").resolve(CALLS), Some(1));
        assert_eq!(Kind::Named("missing").resolve(CALLS), None);
    }

    /// The error is kept beside what the caller hears.
    #[test]
    fn a_reply_says_why_a_call_failed() {
        const ERROR: RuntimeError = RuntimeError::Decode {
            cause: SerializationCause::Truncated,
        };
        let mut body = [0; 4];
        let mut body = SliceBuf::new(&mut body);

        let mut reply = Reply::new(&mut body);
        reply.fault();
        assert_eq!((reply.outcome(), reply.error()), (OutcomeKind::Fault, None));

        let mut reply = Reply::new(&mut body);
        reply.failed(ERROR);
        assert_eq!(
            (reply.outcome(), reply.error()),
            (OutcomeKind::Fault, Some(ERROR))
        );

        let mut reply = Reply::new(&mut body);
        reply.dropped(ERROR);
        assert_eq!(
            (reply.outcome(), reply.error()),
            (OutcomeKind::None, Some(ERROR))
        );
    }
}
