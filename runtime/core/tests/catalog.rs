// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The wire names `contract` spells out are the specification's catalog's.
//! They're kept as literals so `comline-runtime` depends on nothing for
//! them; a published wire name never changes, and this holds them to it.

use comline_catalog::{sets, wire, Kind};
use comline_runtime::contract::{
    FORMAT_JSON, FORMAT_MSGPACK, FORMAT_PACKED, ENVELOPE_CALL1, ENVELOPE_CALL2,
    ENVELOPE_CALL3, ENVELOPE_JSONRPC, HANDSHAKE_1, HANDSHAKE_2, HANDSHAKE_NONE,
};

#[test]
fn every_wire_name_is_the_catalogs() {
    let names = [
        (FORMAT_PACKED, wire::COMLINE_PACKED_1, Kind::Format),
        (FORMAT_JSON, wire::JSON_1, Kind::Format),
        (FORMAT_MSGPACK, wire::MSGPACK_1, Kind::Format),
        (ENVELOPE_JSONRPC, wire::JSONRPC_1, Kind::Envelope),
        (ENVELOPE_CALL1, wire::COMLINE_CALL_1, Kind::Envelope),
        (ENVELOPE_CALL2, wire::COMLINE_CALL_2, Kind::Envelope),
        (ENVELOPE_CALL3, wire::COMLINE_CALL_3, Kind::Envelope),
        (HANDSHAKE_1, wire::COMLINE_HANDSHAKE_1, Kind::Handshake),
        (HANDSHAKE_2, wire::COMLINE_HANDSHAKE_2, Kind::Handshake),
        (HANDSHAKE_NONE, wire::NONE, Kind::Handshake),
    ];
    for (ours, catalog, kind) in names {
        assert_eq!(ours, catalog);
        assert_eq!(comline_catalog::wire(ours).map(|e| e.kind), Some(kind), "{ours}");
    }
    // And the runtime names every official wire name.
    let mut ours: Vec<&str> = names.iter().map(|(name, ..)| *name).collect();
    let mut official = sets::OFFICIAL.to_vec();
    ours.sort_unstable();
    official.sort_unstable();
    assert_eq!(ours, official);
}
