package catalog

// In the order `features.json` lists them. `replaces` names the ids 0.17
// renamed.
features: {
	"name-hash": {
		title:       "name hash"
		description: "FNV-1a 64 of a wire format or envelope name, as the handshake carries it"
	}
	"handshake-1": {
		title:       "handshake"
		description: "the fixed 31-byte frame each side sends first: magic, version, IR hash, wire format, envelope, capabilities"
		replaces: ["handshake"]
	}
	outcome: {
		title:       "outcome"
		description: "a response's outcome: ok with a payload, an error ordinal with its body, or a provider fault"
		replaces: ["envelope"]
	}
	"envelope-call1": {
		title:       "comline.call@1 envelope"
		description: "Comline's own binary envelope of requests and responses"
		replaces: ["framing-datagram"]
	}
	"envelope-call2": {
		title:       "comline.call@2 envelope"
		description: "the comline.call envelope with a request/reply kind and a protocol number, for calls in both directions and several protocols on one connection"
		replaces: ["framing-datagram2"]
	}
	"envelope-call3": {
		title:       "comline.call@3 envelope"
		description: "the comline.call envelope that addresses a call by its protocol's and function's wire numbers, both varints (calls = by_id); replies as comline.call@2"
		since:       "0.4"
		replaces: ["framing-datagram3"]
	}
	"handshake-2": {
		title:       "comline.handshake@2 handshake"
		description: "the compatibility-checking handshake: its hello, answer and verdict messages, and its negotiation steps under every parameter, with every refusal reason"
		since:       "0.4"
		replaces: ["handshake-comline2"]
	}
	stream: {
		title:       "stream framing"
		description: "frames on a byte stream (TCP, a pipe): each behind a u32 little-endian length prefix, refused over the limit, by default 16 MiB (16777216 bytes) in every runtime, or 32767 bytes where a size is 16 bits"
	}
	"envelope-jsonrpc": {
		title:       "JSON-RPC envelope"
		description: "JSON-RPC 2.0 requests and responses, a fault as -32603"
		replaces: ["framing-jsonrpc"]
	}
	"format-json": {
		title:       "JSON wire format"
		description: "values as UTF-8 JSON: a struct as an object"
	}
	"format-msgpack": {
		title:       "MessagePack wire format"
		description: "values as MessagePack: a struct as an array"
	}
	"format-packed": {
		title:       "packed wire format"
		description: "values as comline.packed@1: fixed-width fields back to back, varint lengths, no tags"
	}
	"sizes-packed": {
		title:       "packed sizes"
		description: "how many bytes each kind of value takes in comline.packed@1, each rule proven by values written to exactly its minimum and maximum"
	}
	"sizes-msgpack": {
		title:       "MessagePack sizes"
		description: "how many bytes each kind of value takes in msgpack@1, each rule proven by values written to exactly its minimum and maximum"
	}
	"sizes-json": {
		title:       "JSON sizes"
		description: "how many bytes each kind of value takes in json@1, each rule proven by values written to exactly its minimum and maximum, or by a declared upper bound"
	}
}
