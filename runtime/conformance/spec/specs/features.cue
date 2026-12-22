package conformance

// `features.json` (the wire features) and `codegen.json` (the language
// features a generator implements): stable ids, and the evidence a claim
// about each needs. Each is a langsframew catalog of the `comline` project
// (https://github.com/Kinflou/langsframew, docs/reference/DATA.md "Catalogs").
#Features: close({
	$schema?: string
	project!: "comline"
	ladder!: [...close({
		id!: string
		// A level is a name, or one an observatory checks against the
		// claim's evidence: `by` what, and `within` how many days.
		levels!: [#Level, ...#Level]
	})]
	features!: [...close({
		id!:          string
		title!:       string
		description!: string
		ladder!:      string
		requires!:    string
		// The ids it had before a rename.
		replaces?: [string, ...string]
	})]
	// The features a kind of implementation answers for: a claims report's
	// subject names the one it fills, and the others don't apply to it.
	role?: [...close({
		id!:          string
		title!:       string
		description!: string
		features!: [string, ...string]
		replaces?: [string, ...string]
	})]
})

#Level: string | close({
	id!:     string
	by?:     "fuzz"
	within?: int & >0
})
