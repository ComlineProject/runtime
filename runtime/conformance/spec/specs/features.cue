package conformance

// `features.json`: the wire features, with stable ids, and the evidence a
// claim about each needs: a langsframew catalog
// (https://github.com/Kinflou/langsframew, docs/reference/DATA.md "Catalogs").
#Features: close({
	$schema?: string
	ladder!: [...close({
		id!: string
		levels!: [string, ...string]
	})]
	features!: [...close({
		id!:          string
		title!:       string
		description!: string
		ladder!:      string
		requires!:    string
	})]
})
