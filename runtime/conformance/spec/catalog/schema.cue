package catalog

import "list"

// What every entry may say about where it stands. `since` is the spec
// version that introduced it, where the changelog names one.
#Lifecycle: {
	status:       *"stable" | "experimental" | "deprecated"
	replaced_by?: string
	since?:       =~"^[0-9]+\\.[0-9]+$"
	if status == "deprecated" {
		replaced_by!: string
	}
}

// Where an `@unverified` marker may sit, outermost to innermost: the
// package, a protocol in it, a function of the protocol, one of its
// arguments, a field of a type, a type.
#Scopes: ["package", "protocol", "function", "argument", "field", "type"]
#Scope: or(#Scopes)

// A guarantee Comline gives between peers, which a protocol can give up
// with `@unverified`. Its id is the name written in `accept_unverified`,
// diagnostics and generated docs.
#Guarantee: close({
	#Lifecycle
	title!:       string
	description!: string
	// What gives it up: the handshake, the wire (the format and envelope), a
	// handshake policy, or a type.
	comes_from!: "handshake" | "wire" | "policy" | "type"
	// Where an `@unverified` marker acknowledging it may sit, which follows
	// from where its cause is. In `#Scopes` order, each at most once.
	scopes!: [#Scope, ...#Scope]
})

// A fact a wire entry's profile states, with every value it may take and
// what each means. A handshake's fact that names a guarantee in
// `establishes` is a boolean: `true` establishes it. A handshake's other
// facts take the values they list, like a format's and an envelope's. A fact
// with a `default` may be left out of a profile, which then reads as the
// default.
#Fact: close({
	#Lifecycle
	applies_to!:  "format" | "envelope" | "handshake"
	title!:       string
	description!: string
	values!: {[string]: string}
	establishes?: or([for id, _ in guarantees {id}])
	// What a profile that leaves the fact out is read as: one of `values`.
	default?: or([for v, _ in values {v}])
})

// An official wire entry (a format, envelope or handshake), by its wire
// name: the spelling the handshake hashes.
#WireEntry: close({
	#Lifecycle
	kind!:        "format" | "envelope" | "handshake"
	title!:       string
	description!: string
	// Other spellings a schema may write, resolved to this name.
	aliases: [...string]
	// The spelling core freezes into the IR, where it isn't the wire name:
	// the one used before the names were versioned or renamed. Internal to
	// core's stored IR: a schema can't write it, unless it is also an alias.
	frozen_as?: string
	// Whether `profiles/<name>.json` states its facts.
	profile: bool | *true
	// The feature whose vectors prove it.
	feature?: or([for id, _ in features {id}])
	// How many bytes each kind of value takes: a format's, and only a
	// format's. A format without one has no size rules, and nothing computes
	// one for it.
	sizes?: #Sizes
	tags: [...string]
})

// A reference to a vector case, `<feature>/<name>`.
#CaseRef: =~"^[a-z0-9.@_-]+/[a-z0-9.@_-]+$"

// The cases that prove a rule: at least one, each in the feature the sizes
// name (`specs/check.sh` checks that they exist and show the rule).
#Proofs: [#CaseRef, ...#CaseRef]

// What a count or a length costs on the wire, ahead of what it measures.
// `catalog/readme.md` defines each kind.
#Header:
	close({kind: "none"}) |
	close({kind: "varint_leb128"}) |
	close({kind: "msgpack_str"}) |
	close({kind: "msgpack_array"}) |
	close({kind: "delimited", before: uint, after: uint, between: uint})

// The bytes a kind of value takes: at least `min`, at most `max`. With
// `upper_bound`, `max` is only a bound that no witness reaches: the longest
// value may be shorter.
#Width: close({
	min!:         uint
	max!:         uint
	upper_bound?: true
	proven_by!:   #Proofs
	_min_le_max:  true & (min <= max)
})

// How many bytes each kind of value of a format takes, as data a compiler
// computes a type's range from, and the vectors of `feature` prove: the rule
// of every kind of value has `proven_by` cases. A struct, an enum and an
// array are as the format's facts say (`struct_fields`, `enum_variants`).
// Unions, and enums with fields, are not here: no generator writes one.
#Sizes: close({
	// The feature whose vectors, `vectors/<feature>.json`, prove the rules.
	feature!: or([for id, _ in features {id}])
	scalars!: close({
		"bool"!: #Width
		u8!:     #Width
		u16!:    #Width
		u32!:    #Width
		u64!:    #Width
		u128!:   #Width
		s8!:     #Width
		s16!:    #Width
		s32!:    #Width
		s64!:    #Width
		s128!:   #Width
		f32!:    #Width
		f64!:    #Width
		char!:   #Width
		unit!:   #Width
	})
	// A string, a `char[max N]` and a `char[N]`: a header on the length in
	// bytes, then the characters.
	"string"!: close({header!: #Header, body!: "utf8" | "json_escaped", proven_by!: #Proofs})
	// `T[]` and `T[max N]`: a header on the item count, then the items.
	array!: close({header!: #Header, proven_by!: #Proofs})
	// `T[N]`: a header on N, then the items.
	fixed_array!: close({header!: #Header, proven_by!: #Proofs})
	// `none` bytes for an absent value, `some` bytes and the value for a
	// present one.
	option!: close({none!: uint, some!: uint, proven_by!: #Proofs})
	// A header on the field count, then the fields. With `key_extra`, each
	// field also takes its name's bytes and `key_extra` more.
	"struct"!: close({header!: #Header, key_extra?: uint, proven_by!: #Proofs})
	// A unit variant: by its index as a varint, or by its name behind a header
	// on the name's length.
	"enum"!: close({tag!: "varint_index", proven_by!: #Proofs}) |
		close({tag!: "name", header!: #Header, proven_by!: #Proofs})
})

// A wire feature: a set of vector cases, `vectors/<id>.json`.
#Feature: close({
	#Lifecycle
	title!:       string
	description!: string
	// The level of `ladder` a claim needs to be proven.
	requires: *"passes" | or(ladder)
	// The ids it had before, when a 0.x rename replaced them outright, so
	// claims made under them read as this feature's.
	replaces?: [string, ...string]
})

// The id of a wire feature that exists.
#FeatureRef: or([for id, _ in features {id}])

// A kind of implementation, and the wire features it answers for: an
// observatory reads the others as not applicable to it, rather than missing.
#Role: close({
	#Lifecycle
	title!:       string
	description!: string
	// Each once.
	features!: [#FeatureRef, ...#FeatureRef]
	// The ids it had before. Reports keep naming the role they were made
	// with, so a renamed role lists its old id, and a role reports name stays.
	replaces?: [string, ...string]
})

// What a generator does with a language feature: a row of `codegen.json`.
#CodegenFeature: close({
	#Lifecycle
	title!:       string
	description!: string
	// The level of `codegen_ladder` a claim needs to be proven.
	requires: *"generates" | or(codegen_ladder)
	// As a wire feature's.
	replaces?: [string, ...string]
})

// The evidence a claim's `level` states, weakest first (README "Support,
// and its proof"): `passes`, every case of the feature passes; `fuzzed`, it
// passes, and a fuzz target covering it ran clean.
ladder: ["passes", "fuzzed"]

// The levels an observatory checks against a claim's evidence instead of
// taking them as claimed: `fuzzed`, against the fuzz targets the claim
// names, in a fuzz report at most `within` days older than the claim.
ladder_checks: {fuzzed: {by: "fuzz", within: 30}}

// A generator's claim, weakest first: `generates`, every fixture using the
// feature generates and matches its golden; `compiles`, and the generated
// code builds.
codegen_ladder: ["generates", "compiles"]

// Ids, and nothing else, in each kind: a pattern constraint alone would let
// a label that doesn't match through unchecked.
#SnakeId:   "^[a-z][a-z_]*$"
#WireId:    "^[a-z0-9._-]+(@[0-9]+)?$"
#FeatureId: "^[a-z0-9-]+$"

guarantees: {[=~#SnakeId]: #Guarantee, [!~#SnakeId]: _|_}
facts: {[=~#SnakeId]: #Fact, [!~#SnakeId]: _|_}
wire: {[=~#WireId]: #WireEntry, [!~#WireId]: _|_}
features: {[=~#FeatureId]: #Feature, [!~#FeatureId]: _|_}
codegen: {[=~#FeatureId]: #CodegenFeature, [!~#FeatureId]: _|_}
roles: {[=~#FeatureId]: #Role, [!~#FeatureId]: _|_}

// A role names each of its features once.
_role_features_are_unique: {for id, r in roles {(id): list.UniqueItems() & r.features}}

// Size rules are a format's.
_sizes_are_a_formats: [for id, e in wire if e.sizes != _|_ if e.kind != "format" {id}] & []

// A guarantee's scopes follow from where it comes from: what a type gives
// up can be acknowledged on the type, or on whatever uses it, down from the
// protocol; what the handshake, the policies and the wire give up is
// settled by the package and its protocols, never below a protocol.
_scope_rank: {for i, s in #Scopes {(s): i}}
_scopes_are_ordered: [for id, g in guarantees
	let ranks = [for s in g.scopes {_scope_rank[s]}]
	if len([for i, r in ranks if i > 0 if r <= ranks[i-1] {i}]) > 0 {id}] & []
_scopes_follow_origin: [for id, g in guarantees
	let inner = [for s in g.scopes if _scope_rank[s] >= _scope_rank["function"] {s}]
	if (g.comes_from == "type" && !list.Contains(g.scopes, "type")) || (g.comes_from != "type" && len(inner) > 0) {id}] & []

// A handshake's fact that establishes a guarantee is a boolean.
_boolean_handshake_facts: [for id, f in facts if f.applies_to == "handshake" if f.establishes != _|_ if [for v, _ in f.values {v}] != ["true", "false"] {id}] & []

// An alias names one wire entry, and is never another's wire name. A frozen
// spelling isn't an alias (core reads it from its stored IR only, through
// `sets.frozen`), and names one wire entry: never another's wire name, alias or
// frozen spelling.
_spellings: {
	for id, e in wire for a in e.aliases {(a): id}
}
_aliases_are_unique: list.UniqueItems() & [for id, e in wire for a in e.aliases {a}]
_aliases_are_not_names: [for a, _ in _spellings if wire[a] != _|_ {a}] & []
_frozen: {
	for id, e in wire if e.frozen_as != _|_ {(e.frozen_as): id}
}
_frozen_are_unique: list.UniqueItems() & [for id, e in wire if e.frozen_as != _|_ {e.frozen_as}]
_frozen_names_its_own: [for f, id in _frozen
	if (wire[f] != _|_ && f != id) || (_spellings[f] != _|_ && _spellings[f] != id) {f}] & []

// An official profile, `profiles/<name>.json`: of a wire entry the catalog
// gives a profile, and of that entry's kind. `specs/profile.cue` says the
// rest.
#OfficialProfile: {
	name!: or(sets.profiled)
	kind!: wire[name].kind
	// A format with size rules states them as the catalog does.
	if wire[name].sizes != _|_ {
		sizes!: wire[name].sizes
	}
	...
}
