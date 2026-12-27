package conformance

// `reports/<runtime>.json`: a runtime's claims, with the cases proving each:
// a langsframew claims report (https://github.com/Kinflou/langsframew,
// docs/reference/DATA.md "conformance"), one subject per runtime.
#Report: close({
	$schema?:   string
	format!:    1
	commit?:    string
	run?:       string
	toolchain?: string
	subjects!: [...close({
		// The runtime's language: `rust`, `typescript`
		name!: string
		axes?: [string]:   string
		// The catalog's role it fills (`features.json`), when it answers for
		// part of the wire only.
		role?: string
		claims!: [string]: #ProvenClaim
	})]
})

// A claim, with the cases that prove it and how far that evidence got
// (`level`, of the catalog's ladder). Only a partial one lists failing cases.
// `fuzzed_by` is the support claim's, copied: an observatory grants `fuzzed`
// only when those keys ran clean in the runtime's fuzz report.
#ProvenClaim:
	close({
		state!:    "supported" | "unsupported"
		level?:    "passes" | "fuzzed"
		note?:     string
		tracking?: string
		fuzzed_by?: [#FuzzKey, ...#FuzzKey]
		proven_by!: [...#CaseId]
		failing!: []
	}) |
	close({
		state!:    "partial"
		level?:    "passes" | "fuzzed"
		note?:     string
		tracking?: string
		fuzzed_by?: [#FuzzKey, ...#FuzzKey]
		proven_by!: [...#CaseId]
		failing!: [#CaseId, ...#CaseId]
	})
