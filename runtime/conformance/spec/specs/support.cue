package conformance

// `support/<runtime>.json`: what a runtime claims, per feature.
#Support: close({
	$schema?: string
	runtime!: string
	support!: [string]: #Claim
})

// A claim. Only a partial one lists the cases known to fail. `fuzzed_by`
// names what exercises the feature in the runtime's own fuzz report: its fuzz
// targets, and its property tests as `proptest/<property>`.
#Claim:
	close({
		state!:    "supported" | "unsupported"
		note?:     string
		tracking?: string
		fuzzed_by?: [#FuzzKey, ...#FuzzKey]
	}) |
	close({
		state!:    "partial"
		note?:     string
		tracking?: string
		fuzzed_by?: [#FuzzKey, ...#FuzzKey]
		failing!: [#CaseId, ...#CaseId]
	})
