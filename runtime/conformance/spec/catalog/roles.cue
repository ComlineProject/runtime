package catalog

// The kinds of implementation that answer for part of the wire only. One
// that names no role answers for every feature.
roles: {
	"protocol-core": {
		title:       "protocol core"
		description: "the shared runtime core that a language's runtime binds to: handshakes, envelopes, outcomes and stream framing. The codecs, and the sizes of what they write, are its host's"
		since:       "0.21"
		features: [
			"name-hash",
			"handshake-1",
			"handshake-2",
			"outcome",
			"envelope-call1",
			"envelope-call2",
			"envelope-call3",
			"envelope-jsonrpc",
			"stream",
		]
	}
}
