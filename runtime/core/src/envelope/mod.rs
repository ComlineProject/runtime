//! Alternative [`Envelope`](crate::contract::Envelope) implementations.
//!
//! the `comline.call` envelope is `Call1Envelope` in `contract`; this module
//! holds ones that need `alloc` and extra deps (the `jsonrpc` feature, which
//! `std` implies).

mod jsonrpc;

pub use jsonrpc::JsonRpcEnvelope;
