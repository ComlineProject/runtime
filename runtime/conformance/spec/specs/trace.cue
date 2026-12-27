package conformance

// `trace/cases/<group>.json`: cases of `comline.trace@1`, the form a process
// writes down what its connections did in. What each group asks is in
// `trace/readme.md`.
#TraceCases:
	close({$schema?: string, group!: "records", cases!: [...#TraceRecordCase]}) |
	close({$schema?: string, group!: "headers", cases!: [...#TraceHeaderCase]}) |
	close({$schema?: string, group!: "files", cases!: [...#TraceFileCase]}) |
	close({$schema?: string, group!: "reads", cases!: [...#TraceReadCase]}) |
	close({$schema?: string, group!: "writes", cases!: [...#TraceWriteCase]}) |
	close({$schema?: string, group!: "regions", cases!: [...#TraceRegionCase]})

// By default, exact: writing gives the bytes, and reading them gives the input.
// `accept` is bytes to read as the input, which writing it needn't give.
#TraceRecordCase:
	*close({id!: #CaseId, expect?: "exact" | "accept", record!: #TraceRecord, bytes!: #Hex}) |
	close({id!: #CaseId, expect!: "reject", bytes!: #Hex})

#TraceHeaderCase:
	*close({id!: #CaseId, expect?: "exact" | "accept", header!: #TraceHeader, bytes!: #Hex}) |
	close({id!: #CaseId, expect!: "reject", bytes!: #Hex})

#TraceFileCase: close({
	id!:    #CaseId
	bytes!: #Hex
	result!: close({
		header!: #TraceHeader
		records!: [...#TraceRecord]

		// Each record's time, a zero one taken from the `clock` before it.
		times!: [...#Unsigned]

		// Whether what follows the last record isn't a whole one.
		cut!: bool
	})
})

// Reading a ring from `from`. `written` and `oldest` are what the reader loads
// before and after it copies `ring`.
#TraceReadCase: close({
	id!:      #CaseId
	size!:    uint32
	ring!: [...#TracePatch]
	from!:    #Unsigned
	written!: #Unsigned
	oldest!:  #Unsigned
	result!:
		close({records!: [...#TraceRecord], lost!: #Unsigned, next!: #Unsigned}) |
		close({records!: [...#TraceRecord], lost!: #Unsigned, gave_up!: true})
})

// Appending records to a ring, an empty one unless `initial` says otherwise.
#TraceWriteCase: close({
	id!:   #CaseId
	size!: uint32
	initial?: close({
		ring!: [...#TracePatch]
		oldest!:  #Unsigned
		written!: #Unsigned
	})
	append!: [...close({record!: #TraceRecord, times!: uint & >0})]
	result!: close({
		ring!: [...#TracePatch]
		oldest!:  #Unsigned
		written!: #Unsigned
		skipped!: #Unsigned
	})
})

#TraceRegionCase: close({
	id!:   #CaseId
	size!: uint32
	at!: [...#TracePatch]
	result!:
		close({ready!: false}) |
		close({ready!: true, header!: #TraceHeader, sections!: [...#TraceSection]})
})

#TraceSection: close({
	written!:     #Unsigned
	oldest!:      #Unsigned
	undescribed!: #Unsigned
	skipped!:     #Unsigned
	counters!: close({
		handshakes_failed!:  #Unsigned
		frames_sent!:        #Unsigned
		frames_received!:    #Unsigned
		bytes_sent!:         #Unsigned
		bytes_received!:     #Unsigned
		calls!:              #Unsigned
		replies!:            #Unsigned
		calls_failed!:       #Unsigned
		requests!:           #Unsigned
		recovered!:          #Unsigned
		refused!:            #Unsigned
		transport_failures!: #Unsigned
	})
	slots!: [...#TraceSlot]
	records!: [...#TraceRecord]
})

#TraceSlot:
	close({state!: "unused" | "being_written"}) |
	close({state!: "open", connection!: #TraceRecord, link?: #TraceRecord}) |
	close({state!: "closed", closed_at!: #Unsigned, connection!: #TraceRecord, link?: #TraceRecord})

// Bytes at an offset of memory that is zero everywhere else.
#TracePatch: close({offset!: uint32, bytes!: #Hex})

#TraceHeader: close({
	region!:           bool
	payloads!:         bool
	process!:          uint32
	clock!:            "none" | "monotonic" | "cpu" | "simulated"
	clock_id!:         #Hash128
	ticks_per_second!: #Unsigned
	started!:          #Unsigned
	started_unix!:     #Unsigned
	runtime!: close({name!: string, version!: string})

	// `null` when it isn't known: its length is zero.
	program!: null | (string & !="")
})

// The connection a record is about, `null` for none.
#TraceConnection: null | #Unsigned

#TraceRecord:
	close({kind!: "clock", time!: #Unsigned, connection!: #TraceConnection, unix!: null | #Unsigned}) |
	close({kind!: "connection", time!: #Unsigned, connection!: #TraceConnection, ir_hash!: #Unsigned, package!: null | #TracePackage, capabilities!: uint32, handshake!: string, format!: string, envelope!: string}) |
	close({kind!: "link", time!: #Unsigned, connection!: #TraceConnection, by!: "address", local!: #TraceAddress, peer!: #TraceAddress}) |
	close({kind!: "link", time!: #Unsigned, connection!: #TraceConnection, by!: "process", local!: uint32, peer!: uint32}) |
	close({kind!: "link", time!: #Unsigned, connection!: #TraceConnection, by!: "shared", id!: #Hex}) |
	close({kind!: "lost", time!: #Unsigned, connection!: #TraceConnection, len!: #Unsigned}) |
	close({kind!: "handshake_done", time!: #Unsigned, connection!: #TraceConnection, agreed!: null | #TraceAgreed}) |
	close({kind!: "handshake_failed", time!: #Unsigned, connection!: #TraceConnection, error!: #TraceError}) |
	close({kind!: "frame", time!: #Unsigned, connection!: #TraceConnection, direction!: "sent" | "received", layer!: uint16, len!: uint32, bytes!: #Hex}) |
	close({kind!: "transport_failed", time!: #Unsigned, connection!: #TraceConnection, layer!: uint16, error!: #TraceError, os_error!: null | int32}) |
	close({kind!: "closed", time!: #Unsigned, connection!: #TraceConnection}) |
	close({kind!: "encoding", time!: #Unsigned, connection!: #TraceConnection}) |
	close({kind!: "stale_reply", time!: #Unsigned, connection!: #TraceConnection}) |
	close({kind!: "ended", time!: #Unsigned, connection!: #TraceConnection}) |
	close({kind!: "call_sent", time!: #Unsigned, connection!: #TraceConnection, protocol!: null | uint16, one_way!: bool, request!: #Unsigned, function!: uint16, len!: uint32}) |
	close({kind!: "reply_received", time!: #Unsigned, connection!: #TraceConnection, request!: #Unsigned, outcome!: #TraceOutcome}) |
	close({kind!: "handled", time!: #Unsigned, connection!: #TraceConnection, request!: #Unsigned, outcome!: #TraceOutcome}) |
	close({kind!: "call_failed", time!: #Unsigned, connection!: #TraceConnection, request!: null | #Unsigned, error!: #TraceError}) |
	close({kind!: "request_received", time!: #Unsigned, connection!: #TraceConnection, protocol!: null | uint16, request!: #Unsigned, function!: null | uint16}) |
	close({kind!: "recovered", time!: #Unsigned, connection!: #TraceConnection, recovery!: "params_refused" | "handler_failed", request!: #Unsigned, error!: #TraceError}) |
	close({kind!: "recovered", time!: #Unsigned, connection!: #TraceConnection, recovery!: "reply_too_large", request!: #Unsigned, len!: uint32}) |
	close({kind!: "recovered", time!: #Unsigned, connection!: #TraceConnection, recovery!: "handler_panicked" | "unknown_call" | "nested_too_deep" | "too_many_unanswered", request!: #Unsigned}) |
	close({kind!: "frame_refused", time!: #Unsigned, connection!: #TraceConnection, error!: #TraceError}) |
	close({kind!: "cut_off", time!: #Unsigned, connection!: #TraceConnection, error!: #TraceError}) |
	close({kind!: "socket_read", time!: #Unsigned, connection!: #TraceConnection, len!: #Unsigned}) |
	close({kind!: "socket_written", time!: #Unsigned, connection!: #TraceConnection, len!: #Unsigned}) |
	close({kind!: "call_abandoned", time!: #Unsigned, connection!: #TraceConnection, request!: #Unsigned}) |
	close({kind!: "handler_started", time!: #Unsigned, connection!: #TraceConnection, request!: #Unsigned}) |
	close({kind!: "handler_done", time!: #Unsigned, connection!: #TraceConnection, request!: #Unsigned}) |
	close({kind!: "unknown", time!: #Unsigned, connection!: #TraceConnection, number!: uint8, detail!: uint8, code!: uint16, body!: #Hex})

#TracePackage: close({id!: #Hash128, version!: #Handshake2Version})

// An IPv6 address, or an IPv4 one mapped into it.
#TraceAddress: close({ip!: #Hash128, port!: uint16})

#TraceAgreed: close({
	peer_version!: #Handshake2Version
	protocols!: [...close({
		number!: uint16
		state!:  "accepted" | "lacks_functions" | "refused"
		reason?: #Handshake2Reason
	})]
})

#TraceOutcome:
	close({kind!: "none" | "ok" | "fault"}) |
	close({kind!: "err", id!: uint16})

#TraceValueCause:
	"truncated" | "malformed" | "type" | "missing" | "unknown" | "utf8" |
	"trailing_bytes" | "unsupported" | "other"

#TraceError:
	close({code!: "transport", cause!: "closed" | "shut" | "refused" | "reset" | "io", op!: "connect" | "send" | "recv"}) |
	close({code!: "encode" | "decode", cause!: #TraceValueCause}) |
	close({code!: "envelope" | "timeout" | "unknown_call" | "provider" | "frame_too_large" | "busy" | "buffer_too_small" | "peer_refused"}) |
	close({code!: "remote", id!: uint16}) |
	close({code!: "handshake", cause!: "schema" | "wire_format" | "envelope" | "mismatch" | "malformed" | "parameters" | "other"}) |
	close({code!: "bound_exceeded", measure!: "chars" | "items" | "depth"}) |
	close({code!: "refused", reason!: #Handshake2Reason, side!: #Handshake2Side}) |
	close({code!: "unavailable", cause!: "peer_lacks" | "not_listed"}) |
	close({code!: "unavailable", cause!: "refused", reason!: #Handshake2Reason}) |
	close({code!: "unknown", bytes!: #Hex})
