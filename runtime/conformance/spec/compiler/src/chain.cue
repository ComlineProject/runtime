package cases

// Three packages: `c` depends on `b`, which depends on `a`. `a`'s `Blob`
// holds a string without a maximum that only its own marked `Upload`
// reaches; `b` holds it in `Wrapper`, which only its own marked `Wrap`
// reaches; `c` uses `Wrapper` in `Orders`.
//
// Resolving a dependency takes accepting every unverified protocol of its
// package and of the packages it depends on, as its own build saw them: `c`
// accepts `Upload` as well as `Wrap`.

_a: {
	config: [_allow]
	schemas: api: """
		struct Blob {
		    data: string
		}

		@unverified = "the uploader streams whatever it's given"
		protocol Upload {
		    function put(b: Blob);
		}
		"""
}

// `b`, which depends on `a`.
_b: {
	config: [_allow]
	schemas: api: """
		use a::api::Blob

		struct Wrapper {
		    blob: Blob
		}

		@unverified = "wrapping uploads"
		protocol Wrap {
		    function wrap(w: Wrapper);
		}
		"""
	dependencies: a: {}
}

// `b` accepting `a`'s `Upload`.
_bAccepting: _b & {dependencies: a: accept: Upload: ["bounded_size"]}

// What each package says about a chain (`expect.protocols.<name>.chains`, see
// `compiler/readme.md`): the cases below have `a` and `b` hold types and no
// protocol, so only the package built is asked, except where `b` has a
// protocol of its own that reaches the cause.
//
// `a`'s `Blob`, marked where the value without a maximum is.
_aReason: "legacy gateway, sized by the gateway"
_aMarked: {
	config: [_allow]
	schemas: api: """
		@unverified(bounded_size = "\(_aReason)")
		type Blob = u8[]
		"""
}

// `b`'s `Upload`, holding it, with the marker on the field.
_bMarked: {
	config: [_allow]
	schemas: api: """
		use a::api::Blob

		struct Upload {
		    @unverified(bounded_size = "uploads pass through whatever a gives us")
		    data: Blob
		}
		"""
	dependencies: a: {}
}

// `c`'s `Orders`, reaching `Upload` through `Order`, marked on the field.
_cMarked: {
	config: [_allow]
	schemas: api: """
		use b::api::Upload

		struct Order {
		    @unverified(bounded_size = "orders carry uploads as they are")
		    blob: Upload
		}

		protocol Orders {
		    function send(o: Order);
		}
		"""
	dependencies: b: {}
}

// The chain from `c`'s `Orders` to `a`'s `Blob`, with what each package says.
_blobChain: {
	hops: ["c::api::Order.blob", "b::api::Upload.data", "a::api::Blob"]
	cause: {kind: "unbounded", type: "u8[]"}
	origin_reason: _aReason
}

groups: chain: {
	"unmarked-is-unbounded": {
		about: "a type that holds another package's unbounded value, two packages away, is unbounded where an unmarked protocol uses it"
		packages: {
			a: _a
			b: _bAccepting
			c: {
				schemas: api: """
					use b::api::Wrapper

					protocol Orders {
					    function send(w: Wrapper);
					}
					"""
				dependencies: b: accept: {
					Wrap: ["bounded_size"]
					Upload: ["bounded_size"]
				}
			}
		}
		build: "c"
		expect: {builds: false, errors: ["bounds::unbounded"]}
	}
	"marked-gives-up": {
		about: "a marked protocol using it gives bounded_size up, for its own consumers to accept"
		packages: {
			a: _a
			b: _bAccepting
			c: {
				config: [_allow]
				schemas: api: """
					use b::api::Wrapper

					@unverified = "orders carry the upload"
					protocol Orders {
					    function send(w: Wrapper);
					}
					"""
				dependencies: b: accept: {
					Wrap: ["bounded_size"]
					Upload: ["bounded_size"]
				}
			}
		}
		build: "c"
		expect: {
			builds: true
			protocols: Orders: {
				given_up: ["bounded_size"]
				acknowledged: bounded_size: {scope: "protocol", reason: "orders carry the upload"}
			}
			warnings: ["unverified::bounded-size"]
		}
	}
	"acceptance-needs-every-link": {
		about: "accepting b's protocol is not enough: a's, which b's package contains, is accepted too"
		packages: {
			a: _a
			b: _bAccepting
			c: {
				config: [_allow]
				schemas: api: """
					use b::api::Wrapper

					@unverified = "orders carry the upload"
					protocol Orders {
					    function send(w: Wrapper);
					}
					"""
				dependencies: b: accept: Wrap: ["bounded_size"]
			}
		}
		build: "c"
		expect: {
			builds: false
			error_contains: ["protocol `Upload` is unverified, giving up bounded size"]
		}
	}
	"middle-doesnt-accept-the-first": {
		about: "b's own build fails when it doesn't accept a's protocol, so building c does"
		packages: {
			a: _a
			b: _b
			c: {
				schemas: api: """
					use b::api::Wrapper

					protocol Orders {
					    function send(w: Wrapper);
					}
					"""
				dependencies: b: accept: {
					Wrap: ["bounded_size"]
					Upload: ["bounded_size"]
				}
			}
		}
		build: "c"
		expect: {
			builds: false
			error_contains: ["protocol `Upload` is unverified, giving up bounded size"]
		}
	}

	"three-packages-one-asked": {
		about: "c, whose protocol reaches a's value through b, is the only package asked, and each package has a marker on its own part of the path"
		packages: {
			a: _aMarked
			b: _bMarked
			c: _cMarked
		}
		build: "c"
		expect: {
			builds: true
			protocols: Orders: {
				given_up: ["bounded_size"]
				chains: bounded_size: [_blobChain & {
					packages: {
						c: {asked: true, acknowledged: true}
						b: {asked: false, acknowledged: true}
						a: {asked: false, acknowledged: true}
					}
				}]
			}
			warnings: ["unverified::bounded-size"]
		}
	}
	"two-causes-one-unacknowledged": {
		about: "two paths to two causes are judged each on its own: the one c marked is acknowledged, the one it didn't is refused, whatever b and a marked"
		packages: {
			a: {
				config: [_allow]
				schemas: api: """
					@unverified(bounded_size = "\(_aReason)")
					type Blob = u8[]

					@unverified(bounded_size = "free text from the old CRM")
					type Note = string
					"""
			}
			b: {
				config: [_allow]
				schemas: api: """
					use a::api::Blob
					use a::api::Note

					struct Upload {
					    @unverified(bounded_size = "uploads pass through whatever a gives us")
					    data: Blob
					}

					struct Memo {
					    @unverified(bounded_size = "memos are a's notes")
					    text: Note
					}
					"""
				dependencies: a: {}
			}
			c: {
				config: [_allow]
				schemas: api: """
					use b::api::Memo
					use b::api::Upload

					struct Order {
					    @unverified(bounded_size = "orders carry uploads as they are")
					    blob: Upload
					    memo: Memo
					}

					protocol Orders {
					    function send(o: Order);
					}
					"""
				dependencies: b: {}
			}
		}
		build: "c"
		expect: {builds: false, errors: ["bounds::unbounded"]}
	}
	"upstream-markers-dont-satisfy-the-consumer": {
		about: "a's and b's markers satisfy only a and b: c, whose protocol reaches the value, has to acknowledge it on its own"
		packages: {
			a: _aMarked
			b: _bMarked
			c: {
				config: [_allow]
				schemas: api: """
					use b::api::Upload

					struct Order {
					    blob: Upload
					}

					protocol Orders {
					    function send(o: Order);
					}
					"""
				dependencies: b: {}
			}
		}
		build: "c"
		expect: {builds: false, errors: ["bounds::unbounded"]}
	}
	"upstream-marker-doesnt-satisfy-b": {
		about: "a's marker on the value satisfies only a: b, whose protocol reaches it, has to acknowledge it too"
		packages: {
			a: _aMarked
			b: {
				config: [_allow]
				schemas: api: """
					use a::api::Blob

					struct Upload {
					    data: Blob
					}

					protocol Uploader {
					    function put(u: Upload);
					}
					"""
				dependencies: a: {}
			}
		}
		build: "b"
		expect: {builds: false, errors: ["bounds::unbounded"]}
	}
	"b-acknowledges-its-own-path": {
		about: "with a marker on the field of its own, b's protocol is acknowledged, and a, which has no protocol, isn't asked"
		packages: {
			a: _aMarked
			b: {
				config: [_allow]
				schemas: api: """
					use a::api::Blob

					struct Upload {
					    @unverified(bounded_size = "uploads pass through whatever a gives us")
					    data: Blob
					}

					protocol Uploader {
					    function put(u: Upload);
					}
					"""
				dependencies: a: {}
			}
		}
		build: "b"
		expect: {
			builds: true
			protocols: Uploader: {
				given_up: ["bounded_size"]
				chains: bounded_size: [{
					hops: ["b::api::Upload.data", "a::api::Blob"]
					cause: {kind: "unbounded", type: "u8[]"}
					packages: {
						b: {asked: true, acknowledged: true}
						a: {asked: false, acknowledged: true}
					}
					origin_reason: _aReason
				}]
			}
			warnings: ["unverified::bounded-size"]
		}
	}
	"acknowledges-through-its-own-protocol": {
		about: "b marks no field: its protocol, which reaches a's value, says why, so b is asked and has acknowledged it for c, which accepts that protocol"
		packages: {
			a: _aMarked
			b: {
				config: [_allow]
				schemas: api: """
					use a::api::Blob

					struct Upload {
					    data: Blob
					}

					@unverified = "b's uploader hands the blob on"
					protocol Uploader {
					    function put(u: Upload);
					}
					"""
				dependencies: a: {}
			}
			c: _cMarked & {dependencies: b: accept: Uploader: ["bounded_size"]}
		}
		build: "c"
		expect: {
			builds: true
			protocols: Orders: {
				given_up: ["bounded_size"]
				chains: bounded_size: [_blobChain & {
					packages: {
						c: {asked: true, acknowledged: true}
						b: {asked: true, acknowledged: true}
						a: {asked: false, acknowledged: true}
					}
				}]
			}
			warnings: ["unverified::bounded-size"]
		}
	}
	"marked-struct-that-contains-itself": {
		about: "a marker on a struct that contains itself covers its value and its depth, a chain for each, and the build ends (core#321)"
		packages: app: {
			config: [_allow]
			schemas: api: """
				@unverified(bounded_size = "trees")
				struct Node {
				    children: Node[max 4]
				    data: string
				}

				protocol P {
				    function f(n: Node);
				}
				"""
		}
		build: "app"
		expect: {
			builds: true
			protocols: P: {
				given_up: ["bounded_size"]
				chains: bounded_size: [
					{
						hops: ["app::api::Node.data"]
						cause: {kind: "unbounded", type: "string"}
						packages: app: {asked: true, acknowledged: true}
						origin_reason: "trees"
					},
					{
						hops: ["app::api::Node"]
						cause: {kind: "unbounded_depth", type: "Node"}
						packages: app: {asked: true, acknowledged: true}
						origin_reason: "trees"
					},
				]
			}
			warnings: ["unverified::bounded-size"]
		}
	}
}
