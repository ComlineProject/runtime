package conformance

// `vectors/<feature>.json`: one feature's cases.
#Vectors: close({
	$schema?: string
	feature!: string
	cases!: [...#Case]
})

// One vector: an operation's input and the exact bytes it must produce and
// decode from, or (`expect: "reject"`) bytes the operation must refuse. A
// rejection's input is only what selects the decoder, if anything. A case
// that doesn't say `expect` is exact: `*` picks that when both could hold.
// `expect: "accept"` is bytes the operation must read as the input, though
// encoding the input needn't give them.
#Case:
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "name_hash", input!: close({name!: string})}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "handshake", input!: #HandshakeFrame}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "handshake", input?: #HandshakeFrame}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: #Expect, op!: "handshake_check", input!: #HandshakeFrame}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "outcome", input!: #Reply}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "outcome", input?: #Reply}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "request", input!: #RequestInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "request", input!: #SelectsEnvelope}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "accept", op!: "request", input!: #RequestInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: #Expect, op!: "peer_refusal", input!: #SelectsEnvelope}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "response", input!: #ResponseInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "response", input!: #SelectsEnvelope}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "accept", op!: "response", input!: #ResponseInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: #Expect, op!: "encode", input!: #EncodeInput}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "decode", input!: #DecodedInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "decode", input!: #DecodeInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: #Expect, op!: "stream_prefix", input!: close({len!: uint, max!: uint})}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "stream_split", input!: #StreamSplitInput}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "stream_split", input!: close({max!: uint})}) |
	*close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: "exact", op!: "handshake2_message", input!: #Handshake2Message}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect!: "reject", op!: "handshake2_message", input?: #Handshake2Message}) |
	close({id!: #CaseId, bytes!: #Hex, compare?: #Compare, expect?: #Expect, op!: "handshake2_negotiate", input!: #Handshake2Negotiate}) |
	close({id!: #CaseId, op!: "size", input!: #SizeInput})

// By default, exact.
#Expect: "exact" | "reject"

// How a runtime's output must match the bytes: by default, byte for byte.
#Compare: "bytes" | "json"

// names unhashed
#HandshakeFrame: close({
	ir_hash!:      #Unsigned
	wire_format!:  string
	envelope!:     string
	capabilities!: uint32
})

// A response's outcome.
#Reply:
	close({kind!: "ok", payload!: #Hex}) |
	close({kind!: "err", id!: uint16, body!: #Hex}) |
	close({kind!: "fault"})

#SelectsEnvelope: close({envelope!: string})

#RequestInput: close({
	envelope!:  string
	protocol?:  uint16
	call_id!:   uint16
	method!:    string
	request_id!: #Unsigned
	one_way?:   true
	format!:    string
	params!:    #Value
})

#ResponseInput:
	close({envelope!: string, protocol?: uint16, request_id!: #Unsigned, kind!: "ok", payload!: #Hex}) |
	close({envelope!: string, protocol?: uint16, request_id!: #Unsigned, kind!: "err", id!: uint16, body!: #Hex}) |
	close({envelope!: string, protocol?: uint16, request_id!: #Unsigned, kind!: "fault"})

#EncodeInput: close({
	format!: string

	// When the value's bounds matter; otherwise its own shape is its type
	type?:  #Type
	value!: #Value
})

// What decoding gives.
#DecodedInput: close({
	format!: string
	type!:   #Type
	value!:  #Value
})

// A rejection states no value.
#DecodeInput: close({
	format!: string
	type!:   #Type
})

#StreamSplitInput: close({
	max!: uint
	frames!: [...#Hex]
	rest!:   #Hex
	needed!: uint
})

// comline.handshake@2, as `comline_runtime::handshake::v2` serialises it.

#Hash128: =~"^[0-9a-f]{32}$"

// What a wire number stands for: which protocol of the package, which
// function of the protocol, or what was added under it. A schema compiler
// makes it, and a handshake only compares it with the peer's for the same
// number.
#Identity: =~"^[0-9a-f]{8}$"

#Handshake2Reason:
	"malformed" | "handshake_version" | "exchange_mismatch" |
	"package_mismatch" | "wire_mismatch" | "line_mismatch" |
	"same_version_differs" | "newer_consumer" | "unknown_protocol"

#Handshake2Side: "initiator" | "responder"

#Handshake2Message:
	close({type!: "hello", message!: #Handshake2Hello}) |
	close({type!: "answer", message!: #Handshake2Answer}) |
	close({type!: "verdict", message!: #Handshake2Verdict})

#Handshake2Release: close({
	major!: uint32
	minor!: uint32
	patch!: uint32
})

#Handshake2Version: close({
	major!: uint32
	minor!: uint32
	patch!: uint32
	pre?:   string
})

// New numbers of one thing that calls carry by number, given after a release
// fixed the identities of functions that use it: an enum's variants, or an
// error. `place` says which one, and is only compared, as an identity is.
#Handshake2Addition: close({
	place!: #Identity
	functions!: [...uint16]
	added!: [...close({number!: uint32, identity!: #Identity})]
})

#Handshake2Hello: close({
	exchange!:   "offer" | "symmetric"
	package_id!: #Hash128
	version!:    #Handshake2Version
	wire!: [...close({
		kind!:       "format" | "envelope" | "handshake"
		param_hash!: #Hash128
	})]
	protocols!: [...close({
		number!:     uint16
		identity!:   #Identity
		line!:       #Handshake2Release
		shape_hash!: #Hash128
		functions!: [...close({number!: uint16, identity!: #Identity})]
		// Left out: none.
		additions?: [...#Handshake2Addition]
	})]
})

#Handshake2Refusal: close({
	reason!:   #Handshake2Reason
	side!:     #Handshake2Side
	protocol?: uint16
})

#Handshake2Answer:
	close({
		accept!: close({
			version!: #Handshake2Version
			protocols!: [...close({
				number!: uint16
				status!:
					close({accepted!: close({shape_differs!: bool, missing!: [...uint16]})}) |
					close({refused!: close({reason!: #Handshake2Reason})})
			})]
		})
	}) |
	close({refuse!: #Handshake2Refusal})

#Handshake2Verdict:
	close({
		accept!: close({
			refused!: [...close({number!: uint16, reason!: #Handshake2Reason})]
		})
	}) |
	close({refuse!: #Handshake2Refusal})

#Handshake2Negotiated: close({
	peer_version!: #Handshake2Version
	protocols!: [...close({
		number!: uint16
		state!:
			close({accepted!: close({peer_lacks!: [...uint16]})}) |
			close({refused!: close({reason!: #Handshake2Reason})})
	})]
	warnings?: [...uint16]
})

#Handshake2Negotiate: close({
	step!: "answer_offer" | "conclude_answer" | "judge_hello" | "finish"
	side?: #Handshake2Side
	params?: close({
		scope!:                "protocol" | "package"
		newer_consumer!:       "degrade" | "refuse"
		same_version_differs!: "refuse" | "warn"
		exchange!:             "offer" | "symmetric"
	})
	local?:   #Handshake2Hello
	pending?: #Handshake2Negotiated

	// The message this end sends, if any. Left out for `finish`.
	reply?: null | #Handshake2Message
	result!:
		close({accepted!: #Handshake2Negotiated}) |
		close({refused!: #Handshake2Refusal})
})

// How many bytes a type takes in a format: at least `min`, at most `max` (`null`:
// no bound), and values written to each, as `witnesses`. A `size` case has no
// `bytes`: each witness has its own. The numbers are at most 2^53, so a JSON
// reader that holds numbers as doubles keeps them exact.
//
// - `witnesses.min` encodes to exactly `min` bytes.
// - `witnesses.max` encodes to exactly `max` bytes. It is left out when `max`
//   is `null`, which no value reaches, and when `upper_bound` is `true`: then
//   `max` is only a bound that no value is known to reach.
// - Every value in `between` encodes to a length from `min` to `max`.
//
// Encoding a witness's `value` as `type` in `format` gives its `bytes`
// exactly (not `compare`d as JSON, so a float's text counts too).
#SizeInput: close({
	format!:      #WireName
	type!:        #SizeType
	min!:         #SizeBytes
	max!:         null | #SizeBytes
	upper_bound?: true
	witnesses!: close({
		min!: #Witness
		max?: #Witness
		between?: [...#Witness]
	})
})

#SizeBytes: uint & <=9007199254740991

#Witness: close({value!: #Value, bytes!: #Hex})
