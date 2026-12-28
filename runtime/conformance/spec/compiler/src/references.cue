package cases

import "strings"

// How what another schema declares is named: a type, a constant (a size, a
// value), an error after `!`, a validator. One rule for all of them (core#298),
// which the cases show with types first and then with the others. A qualified
// reference starts with a name a `use` brought into scope, as in Rust, or with
// a root (`package`, `parent`, `self`, `std`, a dependency). Rule and decision:
// https://comlineproject.github.io/docs/proposals/use-paths-and-groups/relative-use/#qualified-references
//
//   - A whole-namespace `use` brings in only its name: after
//     `use package::types`, `types::User` is the way to write it, and a bare
//     `User` is `reference::not-in-scope`. Fix: add `use package::types::User`,
//     or write `types::User`.
//   - A `use` of an item, `{ ... }` or `*` brings in the names it lists: after
//     `use package::types::User`, a bare `User` and not `types::User`, which is
//     `reference::qualifier-not-in-scope`. Fix: write `User`.
//   - A full path works with no `use`: `package::`, `parent::`, `self::`,
//     `std::` and a dependency's name are roots.
//   - A path goes down from a name in scope: `billing::api::Invoice` after
//     `use package::billing`.
//   - A qualified reference is frozen as its resolved path, so each way of
//     writing one reaches the same type. The cases can't read the frozen IR,
//     so they show it by what each spelling reaches: a decoy `Invoice` in
//     another schema holds an unbounded string, and the one reached holds a
//     bounded one, which the protocol using it gives up nothing for.
//
//   - A name defined twice, by a `use` and a declaration of the file or by two
//     `use`s, is `reference::defined-twice`, as in Rust. Fix: rename one, or
//     import with an alias.
//   - Two `*`s that bring in the same name from different places are fine
//     until the name is used; a use of it is `reference::ambiguous` (core#179),
//     as in Rust. A declaration or a `use` of the name decides it. Fix: `use`
//     the one you mean by its name, or write its path.
//   - `parent::` and `self::` mean in a reference what they mean in a `use`.
//   - A schema has each error it throws by the error's own name, whichever way
//     a function writes it, so throwing two errors of one name, or one with the
//     name of something else in the schema, is `reference::defined-twice` too.
//     Fix: rename one where it is declared.
//
// Every error is reported, not only the first. A name or a qualifier that
// nothing declares is `reference::not-in-scope` or
// `reference::qualifier-not-in-scope` as well; only the fix differs, as a fix
// that adds a `use` is offered only where a declaration exists somewhere. A
// path that starts at a name in scope and ends at nothing is
// `reference::not-in-scope`.
//
// A refused reference is an error at once, with the likely rewrite as its
// fix. The fix isn't part of what a case holds a compiler to (a diagnostic is
// matched on its code and severity); it is in each case's description.

_refTypes: """
	struct User {
	    id: u32
	}

	struct Order {
	    id: u32
	}
	"""

// A schema holding `User` as a field, whichever way the type is written.
_refHolder: {
	_ref: string
	text: "struct Account {\n    owner: \(_ref)\n}"
}

// A protocol using an `Invoice`, which is bounded only when it is the one in
// `billing/api`.
_refOrders: {
	_ref: string
	text: "protocol Orders {\n    function send(i: \(_ref));\n}"
}

_refBilling: """
	struct Invoice {
	    data: char[max 64]
	}
	"""

// The decoy: another `Invoice`, in a schema that sorts before `billing`. Its
// string has no maximum, so the schema builds on its own only because its own
// marked protocol reaches the type and gives bounded size up (a position no
// protocol reaches has to be bounded); the protocol is in the expected
// outcome of every case. A spelling that wrongly reaches it from an unmarked
// protocol is `bounds::unbounded`.
_refDumps: "the archive keeps what it is given"
_refArchive: """
	struct Invoice {
	    data: string
	}

	@unverified = "\(_refDumps)"
	protocol Dump {
	    function put(i: Invoice);
	}
	"""

// What the decoy's package expects of `Dump`, beside `Orders`.
_refDump: {
	given_up: ["bounded_size"]
	acknowledged: bounded_size: {scope: "protocol", reason: _refDumps}
}

_refGreeting: """
	struct Greeting {
	    text: char[max 64]
	}
	"""

// The other kinds of name, by what the cases call them. `name` is what `common`
// declares as `declares`, and `text` writes a reference where one goes. `decoy`
// is another `name`, in a schema that sorts before `common`. It doesn't fit
// where `text` writes it (a string for a size, a struct for an error, a
// validator of another type), so a case builds only where its spelling reaches
// `common`'s.
_refKinds: {
	constant: {
		name:     "LIMIT"
		declares: "const LIMIT: u32 = 64"
		decoy:    "const LIMIT: string = \"none\""
		_ref:     string
		text:     "struct Doc {\n    title: char[max \(_ref)]\n}"
		protocols: {}
	}
	error: {
		name:     "Failed"
		declares: "error Failed {\n    message = \"failed\"\n}"
		decoy:    "struct Failed {\n    id: u32\n}"
		_ref:     string
		text:     "protocol Api {\n    function get(id: u32) -> u32 ! \(_ref);\n}"
		protocols: Api: given_up: []
	}
	validator: {
		name:     "Short"
		declares: "validator Short for string {\n    validate {\n        assert(value.length <= 8, \"too long\")\n    }\n}"
		decoy:    "validator Short for u32 {\n    validate {\n        assert(value <= 8, \"too big\")\n    }\n}"
		_ref:     string
		text:     "struct Doc {\n    @validators = [\(_ref)()]\n    title: char[max 64]\n}"
		protocols: {}
	}
}

// Each way of writing `common`'s `_name`, with the `use` it needs.
_refSpellings: {
	_name: string
	"item-bare": {use: "use package::common::\(_name)", ref: _name}
	"alias-bare": {use: "use package::common::\(_name) as Renamed", ref: "Renamed"}
	"glob-bare": {use: "use package::common::*", ref: _name}
	"namespace-qualified": {use: "use package::common", ref: "common::\(_name)"}
	"namespace-alias-qualified": {use: "use package::common as c", ref: "c::\(_name)"}
	"full-package": {use: "", ref: "package::common::\(_name)"}
}

// Each way of writing a name that isn't in scope: the error, and in the
// description why and the fix.
_refRefusals: {
	_name: string
	"namespace-bare-refused": {
		use:   "use package::common"
		ref:   _name
		error: "reference::not-in-scope"
		why:   "a bare \(_name) is not in scope: the use brings in only common (fix, offered because \(_name) is declared in common: add use package::common::\(_name), or write common::\(_name))"
	}
	"item-qualified-refused": {
		use:   "use package::common::\(_name)"
		ref:   "common::\(_name)"
		error: "reference::qualifier-not-in-scope"
		why:   "common is not in scope (fix: write \(_name))"
	}
	"nowhere-bare-refused": {
		use:   "use package::common"
		ref:   "Nowhere"
		error: "reference::not-in-scope"
		why:   "a bare Nowhere that nothing declares is not in scope (no fix that adds a use is offered)"
	}
	"undeclared-refused": {
		use:   "use package::common"
		ref:   "common::Nowhere"
		error: "reference::not-in-scope"
		why:   "common::Nowhere, which common doesn't declare, is not in scope"
	}
}

// Where a constant is a value, not a size: each with `_ref` for one.
_refValues: {
	_ref:    string
	default: "struct Doc {\n    count: u32 = \(_ref)\n}"
	value:   "const MOST: u32 = \(_ref)"
	argument: """
		validator Max for string {
		    most: u32
		    validate {
		        assert(value.length <= params.most, "too long")
		    }
		}

		struct Doc {
		    @validators = [Max(most = \(_ref))]
		    title: char[max 64]
		}
		"""
}

_refPlaces: {
	default:  "field's default"
	value:    "constant's value"
	argument: "validator's argument"
}

groups: references: {
	// A whole-namespace `use` brings in only its name.
	"namespace-qualified": {
		about: "after use package::types, types::User reaches the item"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types\n\n" + (_refHolder & {_ref: "types::User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"namespace-bare-refused": {
		about: "after use package::types a bare User is not in scope: the use brings in only types (fix, offered because User is declared in types: add use package::types::User, or write types::User)"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types\n\n" + (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::not-in-scope"]}
	}
	"namespace-alias-qualified": {
		about: "after use package::types as t, t::User reaches the item"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types as t\n\n" + (_refHolder & {_ref: "t::User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"namespace-alias-original-refused": {
		about: "after use package::types as t only the alias t is in scope, not types, which the alias replaces (fix: write t::User)"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types as t\n\n" + (_refHolder & {_ref: "types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}

	// The forms that name an item bring in the item, and not the namespace.
	"item-bare": {
		about: "after use package::types::User, User reaches the item"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types::User\n\n" + (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"item-qualified-refused": {
		about: "after use package::types::User, types is not in scope (fix: write User)"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types::User\n\n" + (_refHolder & {_ref: "types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}
	"braces-bare": {
		about: "after use package::types::{User, Order}, User reaches the item"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types::{User, Order}\n\n" + (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"braces-qualified-refused": {
		about: "after use package::types::{User, Order}, types is not in scope (fix: write User)"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types::{User, Order}\n\n" + (_refHolder & {_ref: "types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}
	"glob-bare": {
		about: "after use package::types::*, User reaches the item"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types::*\n\n" + (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"glob-qualified-refused": {
		about: "after use package::types::*, types is not in scope (fix: write User)"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types::*\n\n" + (_refHolder & {_ref: "types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}
	// Two `*`s bringing in one name from different schemas: an error where the
	// name is used, as in Rust, and fine where it isn't or where a `use` of
	// the name decides which.
	"glob-ambiguous-refused": {
		about: "after use package::a::* and use package::b::*, which both declare User, a bare User is ambiguous (fix: use package::a::User or use package::b::User, whichever is meant, or write its path)"
		packages: app: schemas: {
			a:   _refTypes
			b:   _refTypes
			api: "use package::a::*\nuse package::b::*\n\n" + (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::ambiguous"]}
	}
	"glob-ambiguous-unused": {
		about: "use package::a::* and use package::b::*, which both declare User, are fine while User isn't used"
		packages: app: schemas: {
			a:   _refTypes
			b:   "struct User {\n    id: u32\n}\n\nstruct Invoice {\n    id: u32\n}"
			api: "use package::a::*\nuse package::b::*\n\n" + (_refHolder & {_ref: "Invoice"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"glob-ambiguous-decided-by-use": {
		about: "after use package::a::* and use package::b::*, use package::b::User decides which User a bare User is"
		packages: app: schemas: {
			a:   _refTypes
			b:   _refTypes
			api: "use package::a::*\nuse package::b::*\nuse package::b::User\n\n" + (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"no-use-bare-refused": {
		about: "a bare User with no use is not in scope (fix, offered because User is declared in package::types: add use package::types::User, or write package::types::User)"
		packages: app: schemas: {
			types: _refTypes
			api:   (_refHolder & {_ref: "User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::not-in-scope"]}
	}
	"no-use-qualified-refused": {
		about: "types::User with no use is not rooted in a name in scope (fix, offered because the package declares types::User: add use package::types, or write package::types::User)"
		packages: app: schemas: {
			types: _refTypes
			api:   (_refHolder & {_ref: "types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}

	// A name or a qualifier that nothing declares has the same two codes, and
	// no fix that adds a `use`, as there is nothing to import.
	"nowhere-bare-refused": {
		about: "a bare Nowhere that no schema of the package or its dependencies declares is not in scope (no fix that adds a use is offered: nothing declares it)"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types\n\n" + (_refHolder & {_ref: "Nowhere"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::not-in-scope"]}
	}
	"nowhere-qualified-refused": {
		about: "nope::types::User, whose first segment matches no name in scope, root or schema, is not in scope (no fix that adds a use is offered: nothing is named nope)"
		packages: app: schemas: {
			types: _refTypes
			api:   (_refHolder & {_ref: "nope::types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}

	"namespace-undeclared-refused": {
		about: "after use package::types, types::Nowhere, which types doesn't declare, is not in scope"
		packages: app: schemas: {
			types: _refTypes
			api:   "use package::types\n\n" + (_refHolder & {_ref: "types::Nowhere"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::not-in-scope"]}
	}

	// A name defined twice is an error, as in Rust: a local declaration with
	// the name of a `use`d item, or two `use`s bringing in the same name. An
	// alias resolves the clash.
	"defined-twice-local-and-use": {
		about: "use package::billing::Invoice and struct Invoice in the same schema define Invoice twice (fix: rename one, or import with an alias: use package::billing::Invoice as BillingInvoice)"
		packages: app: schemas: {
			"billing/api": _refBilling
			"api":         "use package::billing::api::Invoice\n\n" + _refBilling
		}
		build: "app"
		expect: {builds: false, errors: ["reference::defined-twice"]}
	}
	"defined-twice-two-uses": {
		about: "use package::a::User and use package::b::User bring in User twice (fix: rename one, or import with an alias: use package::b::User as BUser)"
		packages: app: schemas: {
			a:   _refTypes
			b:   _refTypes
			api: "use package::a::User\nuse package::b::User\n\nstruct Account {\n    id: u32\n}"
		}
		build: "app"
		expect: {builds: false, errors: ["reference::defined-twice"]}
	}
	"alias-resolves-local-clash": {
		about: "use package::billing::api::Invoice as BillingInvoice beside a local Invoice defines each name once"
		packages: app: schemas: {
			"billing/api": _refBilling
			"api":         "use package::billing::api::Invoice as BillingInvoice\n\n" + _refBilling + "\n\nstruct Account {\n    billed: BillingInvoice\n    own: Invoice\n}"
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"alias-resolves-two-uses": {
		about: "use package::a::User beside use package::b::User as BUser defines each name once"
		packages: app: schemas: {
			a:   _refTypes
			b:   _refTypes
			api: "use package::a::User\nuse package::b::User as BUser\n\nstruct Account {\n    first: User\n    second: BUser\n}"
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}

	// A full path works in a type position without a `use`.
	"full-package": {
		about: "package::types::User in a field needs no use"
		packages: app: schemas: {
			types: _refTypes
			api:   (_refHolder & {_ref: "package::types::User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"full-package-nested": {
		about: "package:: reaches a schema in a directory from one beside it, in a field"
		packages: app: schemas: {
			"shapes/types": _refTypes
			"shapes/api":   (_refHolder & {_ref: "package::shapes::types::User"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"full-parent": {
		about: "parent::common::Error in a field reaches a schema one level up from the importing schema's namespace"
		packages: app: schemas: {
			"shapes/common": "struct Error {\n    code: u32\n}"
			"shapes/api":    (_refHolder & {_ref: "parent::common::Error"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"full-self": {
		about: "self::nested::Type in a field reaches a schema under the importing schema's own namespace"
		packages: app: schemas: {
			"api":        (_refHolder & {_ref: "self::nested::Type"}).text
			"api/nested": "struct Type {\n    id: u32\n}"
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"full-std": {
		about: "std::http::Request in a field needs no use"
		packages: app: schemas: api: (_refHolder & {_ref: "std::http::Request"}).text
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"full-dependency": {
		about: "a dependency's greeting::hello::Greeting in a field needs no use"
		packages: {
			greeting: schemas: hello: _refGreeting
			app: {
				schemas: api: (_refHolder & {_ref: "greeting::hello::Greeting"}).text
				dependencies: greeting: {}
			}
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"full-own-schema-unrooted-refused": {
		about: "a full path to the package's own schema that doesn't start at package, parent or self is not rooted (fix, offered because the schema exists: write package::shapes::types::User)"
		packages: app: schemas: {
			"shapes/types": _refTypes
			"api":          (_refHolder & {_ref: "shapes::types::User"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}

	// A path goes down from a name in scope.
	"descend-namespace": {
		about: "after use package::billing, billing::api::Invoice reaches the nested schema"
		packages: app: schemas: {
			"billing/api": _refBilling
			"api":         "use package::billing\n\n" + (_refHolder & {_ref: "billing::api::Invoice"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"descend-alias": {
		about: "after use package::billing as b, b::api::Invoice reaches the nested schema"
		packages: app: schemas: {
			"billing/api": _refBilling
			"api":         "use package::billing as b\n\n" + (_refHolder & {_ref: "b::api::Invoice"}).text
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"descend-dependency": {
		about: "after use greeting::hello, hello::Greeting reaches the dependency's item"
		packages: {
			greeting: schemas: hello: _refGreeting
			app: {
				schemas: api: "use greeting::hello\n\n" + (_refHolder & {_ref: "hello::Greeting"}).text
				dependencies: greeting: {}
			}
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"descend-dependency-name": {
		about: "after use greeting, a dependency's name on its own, greeting::hello::Greeting reaches the dependency's item"
		packages: {
			greeting: schemas: hello: _refGreeting
			app: {
				schemas: api: "use greeting\n\n" + (_refHolder & {_ref: "greeting::hello::Greeting"}).text
				dependencies: greeting: {}
			}
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"descend-skips-a-segment-refused": {
		about: "after use package::billing, api is not in scope (fix, offered because billing::api exists: write billing::api::Invoice, or add use package::billing::api)"
		packages: app: schemas: {
			"billing/api": _refBilling
			"api":         "use package::billing\n\n" + (_refHolder & {_ref: "api::Invoice"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::qualifier-not-in-scope"]}
	}

	// A qualified reference is frozen as its resolved path: each spelling
	// reaches the `Invoice` in `billing/api`, and not the decoy in `archive`,
	// which an unmarked protocol using it can't give up.
	"resolved-item": {
		about: "use package::billing::api::Invoice, then Invoice, reaches billing::api::Invoice"
		packages: app: {
			config: [_allow]
			schemas: {
				"archive":     _refArchive
				"billing/api": _refBilling
				"api":         "use package::billing::api::Invoice\n\n" + (_refOrders & {_ref: "Invoice"}).text
			}
		}
		build: "app"
		expect: {
			builds: true
			protocols: {Dump: _refDump, Orders: given_up: []}
			warnings: ["unverified::bounded-size"]
		}
	}
	"resolved-namespace": {
		about: "use package::billing::api, then api::Invoice, reaches billing::api::Invoice"
		packages: app: {
			config: [_allow]
			schemas: {
				"archive":     _refArchive
				"billing/api": _refBilling
				"api":         "use package::billing::api\n\n" + (_refOrders & {_ref: "api::Invoice"}).text
			}
		}
		build: "app"
		expect: {
			builds: true
			protocols: {Dump: _refDump, Orders: given_up: []}
			warnings: ["unverified::bounded-size"]
		}
	}
	"resolved-descent": {
		about: "use package::billing, then billing::api::Invoice, reaches billing::api::Invoice"
		packages: app: {
			config: [_allow]
			schemas: {
				"archive":     _refArchive
				"billing/api": _refBilling
				"api":         "use package::billing\n\n" + (_refOrders & {_ref: "billing::api::Invoice"}).text
			}
		}
		build: "app"
		expect: {
			builds: true
			protocols: {Dump: _refDump, Orders: given_up: []}
			warnings: ["unverified::bounded-size"]
		}
	}
	"resolved-alias": {
		about: "use package::billing::api as b, then b::Invoice, reaches billing::api::Invoice"
		packages: app: {
			config: [_allow]
			schemas: {
				"archive":     _refArchive
				"billing/api": _refBilling
				"api":         "use package::billing::api as b\n\n" + (_refOrders & {_ref: "b::Invoice"}).text
			}
		}
		build: "app"
		expect: {
			builds: true
			protocols: {Dump: _refDump, Orders: given_up: []}
			warnings: ["unverified::bounded-size"]
		}
	}
	"resolved-full-path": {
		about: "package::billing::api::Invoice with no use reaches billing::api::Invoice"
		packages: app: {
			config: [_allow]
			schemas: {
				"archive":     _refArchive
				"billing/api": _refBilling
				"api":         "" + (_refOrders & {_ref: "package::billing::api::Invoice"}).text
			}
		}
		build: "app"
		expect: {
			builds: true
			protocols: {Dump: _refDump, Orders: given_up: []}
			warnings: ["unverified::bounded-size"]
		}
	}
	"resolved-decoy": {
		about: "use package::archive, then archive::Invoice, reaches the unbounded Invoice, which an unmarked protocol can't use: the other cases reached billing's"
		packages: app: {
			config: [_allow]
			schemas: {
				"archive":     _refArchive
				"billing/api": _refBilling
				"api":         "use package::archive\n\n" + (_refOrders & {_ref: "archive::Invoice"}).text
			}
		}
		build: "app"
		expect: {builds: false, errors: ["bounds::unbounded"]}
	}

	// A package written before the rule: a namespace `use` and references
	// qualified with the schema's namespace. Its protocols freeze as they did.
	"existing-package-unchanged": {
		about: "use package::models and models::Blob, as written before the rule, freezes the same protocols as the item use does in bounded/other-schema-marked"
		packages: app: {
			config: [_allow]
			schemas: {
				models: """
					struct Blob {
					    data: string
					}

					@unverified = "the uploader streams whatever it's given"
					protocol Upload {
					    function put(b: Blob);
					}
					"""
				api: """
					use package::models

					@unverified = "orders carry the upload"
					protocol Orders {
					    function send(b: models::Blob);
					}
					"""
			}
		}
		build: "app"
		expect: {
			builds: true
			protocols: {
				Upload: {
					given_up: ["bounded_size"]
					acknowledged: bounded_size: {scope: "protocol", reason: "the uploader streams whatever it's given"}
				}
				Orders: {
					given_up: ["bounded_size"]
					acknowledged: bounded_size: {scope: "protocol", reason: "orders carry the upload"}
				}
			}
			warnings: ["unverified::bounded-size"]
		}
	}

	// A constant, an error after `!` and a validator are named by the same
	// rule: each spelling reaches the declaration in `common`, and not the
	// decoy in `archive`.
	for kind, k in _refKinds {
		for spelling, s in _refSpellings & {_name: k.name} {
			let after = [if s.use != "" {"after \(s.use), "}, ""][0]
			"\(kind)-\(spelling)": {
				about: after + "\(s.ref) reaches the \(kind) common::\(k.name)"
				packages: app: schemas: {
					archive: k.decoy
					common:  k.declares
					api:     strings.TrimSpace(s.use + "\n\n" + (k & {_ref: s.ref}).text)
				}
				build: "app"
				expect: {builds: true, protocols: k.protocols}
			}
		}
		"\(kind)-full-dependency": {
			about: "a dependency's greeting::common::\(k.name) reaches its \(kind), with no use"
			packages: {
				greeting: schemas: common: k.declares
				app: {
					schemas: {
						common: k.decoy
						api:    (k & {_ref: "greeting::common::\(k.name)"}).text
					}
					dependencies: greeting: {}
				}
			}
			build: "app"
			expect: {builds: true, protocols: k.protocols}
		}
		for spelling, s in _refRefusals & {_name: k.name} {
			"\(kind)-\(spelling)": {
				about: "after \(s.use), \(s.why)"
				packages: app: schemas: {
					common: k.declares
					api:    s.use + "\n\n" + (k & {_ref: s.ref}).text
				}
				build: "app"
				expect: {builds: false, errors: [s.error]}
			}
		}
		"\(kind)-glob-ambiguous-refused": {
			about: "after use package::a::* and use package::b::*, which both declare \(k.name), a bare \(k.name) is ambiguous (fix: use package::a::\(k.name) or use package::b::\(k.name), whichever is meant, or write its path)"
			packages: app: schemas: {
				a:   k.declares
				b:   k.declares
				api: "use package::a::*\nuse package::b::*\n\n" + (k & {_ref: k.name}).text
			}
			build: "app"
			expect: {builds: false, errors: ["reference::ambiguous"]}
		}
	}

	// A constant's name is one wherever a value is written, not only as a size.
	for place, text in _refValues & {_ref: "common::LIMIT"} {
		"constant-as-\(place)": {
			about: "after use package::common, common::LIMIT as a \(_refPlaces[place]) reaches the constant"
			packages: app: schemas: {
				archive: _refKinds.constant.decoy
				common:  _refKinds.constant.declares
				api:     "use package::common\n\n" + text
			}
			build: "app"
			expect: {builds: true, protocols: {}}
		}
	}
	for place, text in _refValues & {_ref: "LIMIT"} {
		"constant-as-\(place)-refused": {
			about: "after use package::common, a bare LIMIT as a \(_refPlaces[place]) is not in scope (fix, offered because LIMIT is declared in common: add use package::common::LIMIT, or write common::LIMIT)"
			packages: app: schemas: {
				common: _refKinds.constant.declares
				api:    "use package::common\n\n" + text
			}
			build: "app"
			expect: {builds: false, errors: ["reference::not-in-scope"]}
		}
	}
	"values-not-names": {
		about: "an enum's variant, an integer type's bound and the word default name no constant: nothing has to be in scope for them"
		packages: app: schemas: {
			roles: "enum Role {\n    Admin\n    Guest\n}"
			api: """
				use package::roles

				struct Doc {
				    role: roles::Role = Guest
				    top: u64 = u32::MAX
				    count: u32 = default
				    title: char[max u8::MAX]
				}
				"""
		}
		build: "app"
		expect: {builds: true, protocols: {}}
	}
	"validator-full-std": {
		about: "std::validators::StringBounds in @validators needs no use"
		packages: app: schemas: api: """
			struct Doc {
			    @validators = [std::validators::StringBounds(min_chars = 1, max_chars = 8)]
			    title: char[max 8]
			}
			"""
		build: "app"
		expect: {builds: true, protocols: {}}
	}

	// A schema has each error it throws by the error's own name.
	"error-by-two-names": {
		about: "after use package::common and use package::common::Failed, Failed and common::Failed are one error"
		packages: app: schemas: {
			common: _refKinds.error.declares
			api: """
				use package::common
				use package::common::Failed

				protocol Api {
				    function get(id: u32) -> u32 ! Failed;
				    function last() -> u32 ! common::Failed;
				}
				"""
		}
		build: "app"
		expect: {builds: true, protocols: Api: given_up: []}
	}
	"error-defined-twice-refused": {
		about: "a::Failed and b::Failed, both thrown in one schema, define Failed twice there (fix: rename one where it is declared)"
		packages: app: schemas: {
			a: _refKinds.error.declares
			b: _refKinds.error.declares
			api: """
				use package::a
				use package::b

				protocol Api {
				    function get(id: u32) -> u32 ! a::Failed;
				    function last() -> u32 ! b::Failed;
				}
				"""
		}
		build: "app"
		expect: {builds: false, errors: ["reference::defined-twice"]}
	}
	"error-defined-twice-local-refused": {
		about: "common::Failed, thrown in a schema that declares a struct Failed, defines Failed twice there (fix: rename one where it is declared)"
		packages: app: schemas: {
			common: _refKinds.error.declares
			api:    "use package::common\n\nstruct Failed {\n    id: u32\n}\n\n" + (_refKinds.error & {_ref: "common::Failed"}).text
		}
		build: "app"
		expect: {builds: false, errors: ["reference::defined-twice"]}
	}
}
