// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// `no_std`-first: the crate is `#![no_std]` unless the `std` feature is on
// (it is, by default). `--no-default-features` builds `contract` + `wire`.
#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;

// The `core ↔ target` contract — `no_std`, allocation-free. The
// `comline.call` `Envelope`s live here (`contract::Call1Envelope`).
pub mod contract;

// `WireFormat` implementations. `comline.packed@1` needs nothing; JSON and
// MessagePack need `std`.
pub mod format;

// Observers: what watches a connection's drivers without changing them.
// `no_std`, allocation-free.
pub mod observe;

// Bounds on types: the checks generated code calls while decoding and
// encoding, the depth limit, and a single `char`'s UTF-8.
pub mod bounds;

// Alternative `Envelope` implementations that need `alloc` and extra deps
// (JSON-RPC, behind `jsonrpc`). The `comline.call` envelope is in `contract`.
#[cfg(feature = "jsonrpc")]
pub mod envelope;

// The frame transport, the connection handshake, the provider serve loop, the
// consumer call side, and connections carrying calls both ways.
#[cfg(feature = "alloc")]
pub mod client;
#[cfg(feature = "alloc")]
pub mod connection;
#[cfg(feature = "alloc")]
pub mod handshake;
#[cfg(feature = "alloc")]
pub mod serve;
#[cfg(feature = "alloc")]
pub mod transport;

// Writing `comline.trace@1`: what the observers see, as records in a file or in
// memory another process follows.
#[cfg(feature = "alloc")]
pub mod trace;

// Keeps a handler's panic from ending its connection.
#[cfg(feature = "alloc")]
mod panics;

// What a generated `validate()` reports, and the `Validate` trait it implements.
#[cfg(feature = "alloc")]
pub mod validation;
