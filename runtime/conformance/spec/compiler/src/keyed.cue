package cases

// The keyed form, `@waives = { <guarantee> = "<reason>" }`: a reason for
// each guarantee given up, under its id in the catalog. In a schema, the
// entries are separated by commas.
groups: keyed: {
	"exact-set": {
		about: "a reason for each guarantee given up, and no others"
		packages: app: {
			config: [_allow]
			schemas: api: """
				@handshake = "none"
				@waives = {
				    schema_agreement = "the gateway predates Comline",
				    wire_agreement = "the gateway only speaks one encoding"
				}
				protocol P {
				    function f();
				}
				"""
		}
		build: "app"
		expect: {
			builds: true
			protocols: P: {
				given_up: ["schema_agreement", "wire_agreement"]
				acknowledged: {
					schema_agreement: {scope: "protocol", reason: "the gateway predates Comline"}
					wire_agreement: {scope: "protocol", reason: "the gateway only speaks one encoding"}
				}
			}
			warnings: ["waiver::schema-agreement", "waiver::wire-agreement"]
		}
	}
	"unknown-guarantee": {
		about: "a key that is no guarantee's id is an error"
		packages: app: {
			config: [_allow]
			schemas: api: """
				@handshake = "none"
				@waives = {
				    schema_agreement = "the gateway predates Comline",
				    wire_agreement = "the gateway only speaks one encoding",
				    bounded_sise = "a typo"
				}
				protocol P {
				    function f();
				}
				"""
		}
		build: "app"
		expect: {builds: false, errors: ["waiver::unknown-guarantee"]}
	}
	"missing-guarantee": {
		about: "a guarantee given up and not listed is an error"
		packages: app: {
			config: [_allow]
			schemas: api: """
				@handshake = "none"
				@waives = { schema_agreement = "the gateway predates Comline" }
				protocol P {
				    function f();
				}
				"""
		}
		build: "app"
		expect: {builds: false, errors: ["waiver::missing-guarantee"]}
	}
	"not-given-up": {
		about: "a guarantee listed and not given up is a warning, and not frozen"
		packages: app: {
			config: [_allow]
			schemas: api: """
				@handshake = "none"
				@waives = {
				    schema_agreement = "the gateway predates Comline",
				    wire_agreement = "the gateway only speaks one encoding",
				    version_honesty = "just in case"
				}
				protocol P {
				    function f();
				}
				"""
		}
		build: "app"
		expect: {
			builds: true
			protocols: P: given_up: ["schema_agreement", "wire_agreement"]
			warnings: ["waiver::not-given-up", "waiver::schema-agreement", "waiver::wire-agreement"]
		}
	}
	"duplicate-guarantee": {
		about: "a guarantee listed twice is an error"
		packages: app: {
			config: [_allow]
			schemas: api: """
				@handshake = "none"
				@waives = {
				    schema_agreement = "the gateway predates Comline",
				    wire_agreement = "the gateway only speaks one encoding",
				    schema_agreement = "again"
				}
				protocol P {
				    function f();
				}
				"""
		}
		build: "app"
		expect: {builds: false, errors: ["waiver::duplicate-guarantee"]}
	}
}
