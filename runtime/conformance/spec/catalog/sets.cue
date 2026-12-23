package catalog

// Each set is a query over the entries, so it can't drift from them. A
// label that names a top-level field is quoted, so it doesn't shadow it.
sets: {
	"guarantees": [for id, _ in guarantees {id}]
	// Where an `@unverified` marker may sit, outermost to innermost.
	scopes: #Scopes
	formats: [for id, e in wire if e.kind == "format" {id}]
	envelopes: [for id, e in wire if e.kind == "envelope" {id}]
	handshakes: [for id, e in wire if e.kind == "handshake" {id}]
	official: [for id, e in wire for t in e.tags if t == "official" {id}]
	// The wire entries with a profile: `profiles/<name>.json` exists for each.
	profiled: [for id, e in wire if e.profile {id}]
	format_facts: [for id, f in facts if f.applies_to == "format" {id}]
	envelope_facts: [for id, f in facts if f.applies_to == "envelope" {id}]
	handshake_facts: [for id, f in facts if f.applies_to == "handshake" {id}]
	// Every feature: `vectors/<id>.json` exists for each.
	"features": [for id, _ in features {id}]
	// Every alias, to the wire name it resolves to.
	aliases: _spellings
	// Every frozen spelling, to the wire name it stands for: what core reads
	// back from its stored IR. Not an alias: a schema can't write one.
	frozen: _frozen
}

// What `catalog/gen/catalog.json` holds, for readers without CUE.
catalog: {
	"guarantees": guarantees
	"facts":      facts
	"wire":       wire
	"features":   features
	"codegen":    codegen
	"roles":      roles
	"sets":       sets
}

// What `features.json` holds, in the shape `specs/features.cue` gives it: a
// langsframew catalog of the `comline` project.
features_json: {
	$schema: "specs/gen/features.schema.json"
	project: "comline"
	"ladder": [{id: "wire", levels: [for l in ladder {[if ladder_checks[l] != _|_ {{id: l, ladder_checks[l]}}, l][0]}]}]
	"features": [for id, f in features {
		"id": id, title: f.title, description: f.description, "ladder": "wire", requires: f.requires
		if f.replaces != _|_ {replaces: f.replaces}
	}]
	role: [for id, r in roles {
		"id": id, title: r.title, description: r.description, "features": r.features
		if r.replaces != _|_ {replaces: r.replaces}
	}]
}

// What `codegen.json` holds, in the same shape: the generators' catalog.
codegen_json: {
	$schema: "specs/gen/features.schema.json"
	project: "comline"
	"ladder": [{id: "codegen", levels: codegen_ladder}]
	"features": [for id, f in codegen {
		"id": id, title: f.title, description: f.description, "ladder": "codegen", requires: f.requires
		if f.replaces != _|_ {replaces: f.replaces}
	}]
}
