package conformance

import "github.com/comlineproject/specification/catalog"

// `compiler/cases/<group>.json`: compiler conformance cases. Each is a schema
// graph as data, with the outcome any compiler must reproduce for it: the
// way runtimes reproduce the vectors' bytes. `compiler/readme.md` says what
// a case holds and how a compiler runs one.
#CompilerCases: close({
	$schema?: string
	// The file's name: every case's id is `<group>/<name>`.
	group!: =~"^[a-z0-9-]+$"
	cases!: [...#CompilerCase]
})

#CompilerCase: close({
	id!: #CaseId
	// One line.
	description!: =~"^[^\n]+$"
	// The case's packages: one to build, and the ones it depends on, directly
	// or not. Each is a directory named after it, side by side.
	packages!: [#CompilerPackage, ...#CompilerPackage]
	// The package to build: one of `packages`.
	build!: #CompilerPackageName
	expect!: #CompilerExpect
})

// A package's name is its congregation's, its directory's and the name
// its dependants use it by in `use`.
#CompilerPackageName: =~"^[a-z][a-z0-9_]*$"

#CompilerPackage: close({
	name!: #CompilerPackageName
	// `config.idp`, whole.
	config!: string
	// The schema files, `src/<namespace>.ids`.
	schemas!: [...close({
		path!: =~"^src/([a-z][a-z0-9_]*/)*[a-z][a-z0-9_]*\\.ids$"
		text!: string
	})]
	// The packages this one depends on by path (`../<name>`), as `config`
	// declares them. Restated here so a runner can lay the packages out, and
	// a check can hold them to `config`, without reading `config.idp`.
	dependencies!: [...close({
		name!: #CompilerPackageName
		// The waivers `config` accepts of the dependency's protocols: a
		// protocol's name and the guarantees it gives up, which have to be
		// exactly its set.
		accept_waivers?: [string]: [...#CompilerGuarantee]
	})]
})

// A guarantee's id in the catalog.
#CompilerGuarantee: or([for id, _ in catalog.guarantees {id}])

// What building the package gives. A build that succeeds says what each of
// its protocols gives up, and its warnings; one that fails, its errors, as
// codes where they have one and else as text.
#CompilerExpect: #CompilerBuilds | #CompilerFails

#CompilerBuilds: close({
	builds!: true
	// Every protocol of the package built, and no others.
	protocols!: [...#CompilerProtocol]
	// The warnings, and no others.
	diagnostics!: [...#CompilerWarning]
})

#CompilerFails: close({
	builds!: false
	// The errors, and no others, of those that have a code.
	diagnostics!: [...#CompilerError]
	// For an error without a code: text its message contains. Provisional,
	// until such errors get codes.
	error_contains?: [string, ...string]
})

#CompilerProtocol: close({
	name!: =~"^[A-Z][A-Za-z0-9]*$"
	// The guarantees it gives up, as a set: what is frozen with it.
	given_up!: [...#CompilerGuarantee]
	// Who acknowledged some of what it gives up, and the reason shown for it,
	// where the case asserts it: guarantees it doesn't list aren't asserted.
	acknowledged?: [...close({
		guarantee!: #CompilerGuarantee
		// Where the acknowledgement was written: on the protocol, or in
		// `config.idp` for the package.
		scope!: catalog.#Scope & ("package" | "protocol")
		reason?: string
	})]
	// The path to each cause of some of what it gives up, package by package
	// (the chains of `compiler/readme.md`). For a guarantee with a chain
	// listed, the chains listed are all of its chains, one for each distinct
	// path, as a set; a guarantee with none listed isn't asserted.
	chains?: [...#CompilerChain]
})

// One path from a protocol to a cause of a guarantee it gives up. What a
// compiler displays about it, such as the function and argument the protocol
// reaches the first hop from, isn't here.
#CompilerChain: close({
	guarantee!: #CompilerGuarantee
	// The declarations it passes through, outward from the consumer, in the
	// full namespace with `.` before a member: `c::api::Order.blob`. Empty
	// when the cause is in the protocol's own function.
	hops!: [...#CompilerHop]
	cause!: #CompilerCause
	// What each package on the chain says about it, the package built
	// included. An order says nothing.
	packages!: [#CompilerLink, ...#CompilerLink]
	// The reason of the origin's marker nearest the cause, where the case
	// asserts it.
	origin_reason?: string
})

// `<package>::<namespace>::<Type>`, and `.<member>` where the path leaves the
// type through a field. A package is named the way its dependant names it.
#CompilerHop: =~"^[a-z][a-z0-9_]*(::[a-z][a-z0-9_]*)+::[A-Z][A-Za-z0-9_]*(\\.[A-Za-z_][A-Za-z0-9_]*)?$"

// Where a chain ends: the kind of cause, and for a value without a maximum
// or a struct with no depth limit the type, as the schema writes it (`string`,
// `u8[]`; the struct's name for a depth).
#CompilerCause: or([
	close({kind!: "unbounded", type!: string}),
	close({kind!: "unbounded_depth", type!: string}),
	close({kind!: "wire"}),
	close({kind!: "package_setting"}),
	close({kind!: "protocol_setting"}),
	// A part of the chain the build couldn't see, which counts as given up.
	close({kind!: "unseen"}),
])

#CompilerLink: close({
	package!: #CompilerPackageName
	// Whether the package is asked about the chain: a protocol of its own
	// reaches the cause. The package built always is, and every consumer of a
	// protocol that reaches the cause; a package whose types lie on the path
	// and none of whose protocols reaches the cause is not asked.
	asked!: bool
	// Whether a marker of the package acknowledges the chain: on its part of
	// the path, or on a protocol of its own that reaches the cause. A package
	// that is asked and doesn't makes the build fail, so in a build that
	// succeeds `asked` implies `acknowledged`.
	acknowledged!: bool
})

// A diagnostic is matched on its code and severity, not its message. The
// vocabulary is closed; a code not here has no case yet.
#CompilerDiagnostic: #CompilerError | #CompilerWarning

#CompilerError: or([
	close({code!: "waiver::missing-marker", severity!: "error"}),
	close({code!: "waiver::missing-reason", severity!: "error"}),
	close({code!: "waiver::unknown-guarantee", severity!: "error"}),
	close({code!: "waiver::duplicate-guarantee", severity!: "error"}),
	close({code!: "waiver::missing-guarantee", severity!: "error"}),
	close({code!: "waiver::wrong-scope", severity!: "error"}),
	// A part of a chain the build can't see counts as given up, and a build
	// refuses it (fail closed). A full build sees every part, so no case
	// shows it: that needs a partial view.
	close({code!: "waiver::unseen", severity!: "error"}),
	close({code!: "bounds::unbounded", severity!: "error"}),
	close({code!: "bounds::unbounded-depth", severity!: "error"}),
	close({code!: "settings::forbidden", severity!: "error"}),
	close({code!: "config::reserved-dependency-name", severity!: "error"}),
	close({code!: "import::bare-own-schema-path", severity!: "error"}),
	close({code!: "import::unresolved", severity!: "error"}),
	close({code!: "reference::not-in-scope", severity!: "error"}),
	close({code!: "reference::qualifier-not-in-scope", severity!: "error"}),
	close({code!: "reference::defined-twice", severity!: "error"}),
	close({code!: "reference::ambiguous", severity!: "error"}),
	// Named connection sets.
	close({code!: "connection::unassigned", severity!: "error"}),
	close({code!: "connection::not-on-a-connection", severity!: "error"}),
	close({code!: "connection::bad-set-name", severity!: "error"}),
	close({code!: "connection::name-taken", severity!: "error"}),
	close({code!: "connection::unsupported-wire", severity!: "error"}),
	close({code!: "connection::wire-mismatch", severity!: "error"}),
	close({code!: "connection::unknown-set", severity!: "error"}),
	close({code!: "connection::duplicate-set", severity!: "error"}),
	close({code!: "connection::empty-list", severity!: "error"}),
	close({code!: "validation::annotation-value-mismatch", severity!: "error"}),
])

#CompilerWarning: or([
	close({code!: "waiver::not-given-up", severity!: "warning"}),
	close({code!: "waiver::nothing-given-up", severity!: "warning"}),
	close({code!: "waiver::schema-agreement", severity!: "warning"}),
	close({code!: "waiver::wire-agreement", severity!: "warning"}),
	close({code!: "waiver::wire-conformance", severity!: "warning"}),
	close({code!: "waiver::bounded-size", severity!: "warning"}),
	close({code!: "waiver::version-honesty", severity!: "warning"}),
])
