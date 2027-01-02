package catalog

// The language features a generator implements, in the order `codegen.json`
// lists them: a generator's claims are made against them. `replaces` names the
// ids 0.17 renamed.
codegen: {
	structs: {
		title:       "structs"
		description: "`struct` declarations"
	}
	enums: {
		title:       "enums"
		description: "`enum` declarations"
	}
	"optional-fields": {
		title:       "optional fields"
		description: "fields marked `optional`"
	}
	arrays: {
		title:       "arrays"
		description: "variable-length arrays, `T[]`"
	}
	"fixed-arrays": {
		title:       "fixed-length arrays"
		description: "fixed-length arrays, `T[N]`"
	}
	"large-fixed-arrays-nested": {
		title:       "fixed arrays over 32 elements, nested"
		description: "a `T[N]` with N over 32 anywhere but a field's own, non-optional type: inside another array, optional, an alias, an argument or a return"
	}
	unions: {
		title:       "unions"
		description: "`union(A B ...)` types"
	}
	"type-aliases": {
		title:       "type aliases"
		description: "`type Name = ...` declarations"
	}
	constants: {
		title:       "constants"
		description: "`const` declarations"
	}
	protocols: {
		title:       "protocols"
		description: "`protocol` declarations and their functions"
	}
	errors: {
		title:       "errors"
		description: "`error` declarations"
	}
	throws: {
		title:       "functions that throw"
		description: "functions declared with `! Error`"
	}
	validators: {
		title:       "validators"
		description: "`@validators` on fields and type aliases, checked in generated code"
	}
	imports: {
		title:       "imports between schemas"
		description: "`use` of another schema's declarations"
	}
	"nested-namespaces": {
		title:       "nested namespaces"
		description: "schemas in subdirectories (`chat::admin`)"
	}
	"lib-mode": {
		title:       "`lib` mode"
		description: "`--mode lib`: a buildable package, not bare source files"
	}
	"external-std": {
		title:       "`external_std`"
		description: "`[generate] external_std`: `std` referenced as its own package"
	}
	"linked-dependencies": {
		title:       "linked dependencies"
		description: "`[generate] dependencies = \"link\"`: each dependency referenced as its own package, not inlined"
	}
	"validate-on-decode": {
		title:       "`validate_on_decode`"
		description: "`[generate] validate_on_decode`: decoding runs the checks"
	}
	"envelope-jsonrpc": {
		title:       "JSON-RPC envelope"
		description: "`@envelope = \"jsonrpc\"` (or as the package default)"
		replaces: ["framing-jsonrpc"]
	}
	"handshake-none": {
		title:       "no handshake"
		description: "`@handshake = \"none\"` (or as the package default)"
	}
	"envelope-call3": {
		title:       "`comline.call@3` envelope"
		description: "`@envelope = \"comline.call@3\"` (or as the package default): calls addressed by wire numbers"
		replaces: ["framing-datagram3"]
	}
	"handshake-2": {
		title:       "`comline.handshake@2` handshake"
		description: "`@handshake = \"comline.handshake@2\"` (or as the package default): compatibility checked by each version's facts, calls the peer lacks failing locally"
		replaces: ["handshake-comline2"]
	}
	connections: {
		title:       "connections"
		description: "protocols on a connection, with calls in both directions: `comline.call@3` (the default) or `comline.call@2`, or `@provider = Client` / `Multiple`"
	}
	async: {
		title:       "`async`"
		description: "`[generate] async`: connection protocols get async handlers and senders"
	}
	"format-packed": {
		title:       "the `comline.packed@1` format"
		description: "`wire.format = \"comline.packed@1\"`, the default: fixed-width fields, no tags"
	}
	"format-json": {
		title:       "the `json@1` format"
		description: "`wire.format = \"json@1\"`"
	}
	"format-msgpack": {
		title:       "the `msgpack@1` format"
		description: "`wire.format = \"msgpack@1\"`"
	}
	bounds: {
		title:       "bounds"
		description: "a maximum or exact length on a string or list (`char[max 64]`, `char[8]`, `T[max N]`), or a depth limit (`@max_depth`): checked while decoding and encoding"
	}
	chars: {
		title:       "single characters"
		description: "`char`: one Unicode scalar value"
	}
	"connection-sets": {
		title:       "connection sets"
		description: "`@connection = <set>`: each named set of protocols on a connection of its own, with the wire `connections` in `config.idp` gives it"
	}
}
