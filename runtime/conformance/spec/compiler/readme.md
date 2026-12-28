# Compiler conformance cases

Schema graphs as data, each with the outcome any compiler must reproduce:
core, the language server, or another tool, the way a runtime must reproduce
the [vectors](../README.md#the-corpus)' bytes. The cases say which guarantees a
protocol gives up, who acknowledged them and why, and which errors and
warnings a build reports, for the rules of
[the proposal](https://github.com/ComlineProject/docs/blob/proposals/shared-vocabulary/docs/docs/proposals/shared-vocabulary/granular-unverified.md)
that core implements today. They are
[core#224](https://github.com/ComlineProject/core/issues/224)'s, and the
outcomes are those of core at `ba1940d`.

| What | Where |
| --- | --- |
| The cases, one JSON file a group | [`cases/<group>.json`](cases) |
| The format of a file, in CUE, and as JSON Schema | [`specs/compiler.cue`](../specs/compiler.cue), [`specs/gen/compiler.schema.json`](../specs/gen/compiler.schema.json) |
| The cases' source, which the JSON is generated from | [`src/`](src) |
| What the schema can't say, checked by `jq` | [`specs/compiler.jq`](../specs/compiler.jq) |

`specs/check.sh` regenerates `cases/` from `src/` and vets it, and CI runs it
with `--check`, which fails when a file is stale. Edit `src/`, never `cases/`.

## A case

```json
{
  "id": "marker/missing-marker",
  "description": "a protocol with no handshake gives up two guarantees and has to say why",
  "packages": [
    {
      "name": "app",
      "config": "congregation app\nspecification_version = 1\nsettings = { annotations = { unverified = { allowed = true } } }\n",
      "schemas": [
        {
          "path": "src/api.ids",
          "text": "@handshake = \"none\"\nprotocol P {\n    function f();\n}\n"
        }
      ],
      "dependencies": []
    }
  ],
  "build": "app",
  "expect": {
    "builds": false,
    "diagnostics": [
      {
        "code": "unverified::missing-marker",
        "severity": "error"
      }
    ]
  }
}
```

- **`id`** is `<group>/<name>`, the group being the file's. An id is stable,
  as a vector's is.
- **`description`** is one line.
- **`packages`** are the packages of the case: the one to build and those it
  depends on, directly or not. Each has a `name`, which is its congregation's,
  its directory's and how its dependants say it in `use`; its `config.idp` as
  `config`, whole; its `schemas`, each a `path` under the package
  (`src/<namespace>.ids`, as on disk) and its `text`; and its `dependencies`:
  the packages it depends on by path (`../<name>`) and, for each, what the
  config accepts of its unverified protocols (`accept_unverified`, a protocol
  and the guarantee ids it gives up). The config text declares the same: the
  compiler reads that, and `dependencies` restates it so a runner can lay the
  packages out and a check can hold them to each other without reading
  `config.idp`. A package never depends on itself or in a cycle.
- **`build`** names the package to build.
- **`expect`** is the outcome, below.

Texts are written as they are, with the newlines JSON escapes. In a schema's
annotation a dictionary's entries are separated by commas
(`@unverified = { a = "..." , b = "..." }`); in `config.idp` by whitespace.

### What is expected

**`builds`** says whether the package builds.

For a build that **succeeds**:

- **`protocols`** lists every protocol of the package built, not those of its
  dependencies, and no others, each with:
  - **`given_up`**: the guarantee ids it gives up, the set frozen with it.
    An order says nothing. A protocol that gives up nothing has `[]`.
  - **`acknowledged`**, where the case asserts it: for each guarantee listed,
    the **`scope`** it was acknowledged at, `protocol` (the protocol's own
    `@unverified`, which wins where both say) or `package` (`config.idp`'s
    `unverified`, which core freezes with the protocol as
    `unverified_package`), and the **`reason`** shown for it. A guarantee not
    listed isn't asserted. Only a guarantee given up is listed.
  - **`chains`**, where the case asserts them: the path to each cause of a
    guarantee given up, package by package ([chains](#chains), below). For a
    guarantee that has a chain listed, the chains listed are all of its chains;
    a guarantee with none listed isn't asserted.
- **`diagnostics`** are the warnings the build reports for the package's own
  schemas and config, and no others: a warning of a dependency is its authors'
  to act on, and is not the case's.

For a build that **fails**:

- **`diagnostics`** are the errors with a code, and no others.
- **`error_contains`**, for an error without a code, lists text its message
  contains. Core reports a dependency that isn't accepted as a plain error.
  The substrings are minimal and as stable as core's wording; they are
  **provisional**, and go when those errors get codes.
- A failing build says why with one or the other. It has no `protocols`, and
  no warnings: they aren't reported once a build fails.

A diagnostic is `{ "code", "severity" }`, matched on both and never on message
text, as a set: each once, in any order. The codes the corpus uses are a
closed list in [`specs/compiler.cue`](../specs/compiler.cue): a rule's code
that isn't there has no case yet. A case is written so that its outcome has
one cause, so which stage of a compiler stops the build first doesn't matter.

### Chains

For each guarantee a protocol gives up, a **chain** is the path from the
protocol to one of its causes, package by package. A build computes chains and
never stores them, so a case can state them only for a build that succeeds, on
its protocols. A chain has:

- **`guarantee`**, the guarantee it is a cause of.
- **`hops`**: the declarations the path passes through, outward from the
  consumer, each written in the full namespace with `.` before a member:
  `c::api::Order.blob`, the field `blob` of the type `Order` in the `api`
  schema of `c`. The type the cause is in ends the list without a member when
  the cause is the type itself (a struct's depth, or an alias of a value
  without a maximum: `a::api::Blob`). A package further up the chain is named
  the way its dependant names it. A cause in the protocol's own function (a
  `string` argument) is a chain with no hops.
- **`cause`**: its `kind`, and for the first two the `type`.
  `unbounded`: a string or list without a maximum, with its `type` as the
  schema writes it (`string`, `u8[]`; `char[]` is a `string`).
  `unbounded_depth`: a struct that can contain itself and has no
  `@max_depth`, with the struct's name as the `type`. `wire`: a format or
  envelope that ships no vectors. `package_setting`: a setting of `config.idp`
  the protocol takes (`wire = { handshake = "none" }`). `protocol_setting`: a setting the
  protocol writes itself (`@handshake = "none"`). `unseen`: a part of the chain
  the build couldn't see, which counts as given up (see
  [fail closed](#fail-closed)).
- **`packages`**: one entry for each package on the chain, the package built
  included, as a set. Each says whether the package was **asked** and whether
  it **acknowledged** the chain.
- **`origin_reason`**, where the case asserts it: the reason of the origin's
  marker nearest the cause. The origin is the package the cause is in.

The rules:

- **Who is asked.** A package is asked about a chain when a protocol of its own
  reaches the cause. The package built always is, and so is every consumer of a
  protocol that reaches it. A package whose types lie on the path, and none of
  whose protocols reaches the cause, is **not asked**: a library of types alone
  gives nothing up by itself.
- **Once per package.** Each package that is asked acknowledges the chain once:
  with a marker anywhere on its part of the path (on the field, the type, the
  argument, the function or the protocol, as the guarantee's scopes allow), or
  on a protocol of its own that reaches the cause. Another package's marker
  doesn't count for it, the origin's included: the origin's marker satisfies
  only the origin. A package that is asked and hasn't acknowledged makes the
  build fail, so in a case that builds, `asked` implies `acknowledged`. A
  package that isn't asked is `acknowledged: true` when it has a marker on the
  path, which is where its reason comes from, and `false` when it has none.
- **The origin's reason** is that of the origin's marker nearest the cause, the
  innermost scope.
- **A diamond is a chain for each distinct path.** Two arguments that reach the
  same hops to the same cause are one chain: the function and the argument a
  protocol reaches the first hop from are display, not part of a chain, and
  aren't in a case. Neither is how many chains a tool shows; a case holds few
  enough for a compiler to keep them all (core keeps at most 256 for a
  protocol).

#### Fail closed

A part of a chain a build can't see, a dependency's declaration it didn't
compile or a format, envelope or handshake its view holds no declaration of, is the cause `unseen`,
and counts as given up: a build refuses it with `unverified::unseen`. A full
build sees every part, so it never occurs there, and no case shows it: that
needs a partial view of the packages, which a case can't state. The code is in
the closed list, and a case for it comes with a way to state that view.

## Running a case

For each case in each file of `cases/`:

1. Write every package into its own directory, side by side:
   `<root>/<name>/config.idp` from `config`, and each schema at its `path`
   under `<root>/<name>/`.
2. Build the package named by `build`, as `comline build` would resolve its
   dependencies from the paths its config declares, and no further (no
   fetching, no code generation).
3. Compare: whether it built, then per `expect`. The frozen set and the
   acknowledgements are what the build froze with each protocol; the chains are
   what it found for each (they aren't frozen); the diagnostics are what it
   reported, by code and severity.

A tool that can only compile one package's sources in memory can't run the
cases with `dependencies`, which are in `acceptance` and `chain`.

## The corpus

| Group | Covers |
| --- | --- |
| `marker` | the gate (`annotations.unverified.allowed`); a marker required where a protocol gives something up (its own `@handshake`, the package's default); its reason; a marker where nothing is given up |
| `keyed` | `@unverified = { <guarantee> = "<reason>" }`: the exact set, an unknown id, a missing one, one listed that isn't given up, one listed twice |
| `package` | `unverified` in `config.idp`: the keyed and plain forms covering what a protocol takes from the package's settings; a protocol with its own `@handshake` not covered; `unverified::wrong-scope` for `bounded_size`; a guarantee no protocol gives up through it; the gate; a marker adding `bounded_size` |
| `bounded` | `bounded_size`: a string or list without a maximum, a type that contains itself without `@max_depth`, a type from another schema of the package that holds one, each unmarked (an error) and marked (given up), a type no protocol reaches (it has to be bounded: an error where it holds a string or list without a maximum, even where the package allows `@unverified`), and the bounded variants |
| `acceptance` | a dependency's unverified protocols accepted under it in `config.idp`: not at all, exactly, for less, for more; the reasons the consumer is shown; the dependency judged by its own package |
| `imports` | where a `use` path starts: a package's own schemas only through `package::`, `parent::` or `self::` (a bare path to one is `import::bare-own-schema-path`, in each form of a `use`), a dependency's and `std`'s paths as they were, a path matching nothing (`import::unresolved`), a schema named like a dependency, and the names a dependency can't have |
| `references` | how what another schema declares is named, the Rust model, shown with types and then with constants, errors and validators: a whole-namespace `use` brings in only its name (`types::User`, and a bare `User` is `reference::not-in-scope`); a `use` of an item, `{...}` or `*` brings in the names it lists (and `types::User` after it is `reference::qualifier-not-in-scope`); a full path (`package::`, `parent::`, `self::`, `std::`, a dependency's) with no `use`; a path going down from a name in scope, a dependency's name included, and one that ends at nothing; a name defined twice (`reference::defined-twice`) and an alias resolving it; a name two `*`s bring in from different schemas, used (`reference::ambiguous`), unused, and decided by a `use` of it; each spelling reaching the same type, and a package written before the rule unchanged; for a constant (as a size, a default, a constant's value, a validator's argument), an error after `!` and a validator in `@validators`, each spelling and each refusal again; two thrown errors of one name |
| `connection` | named connection sets (`@connection`): one name and a list, a protocol in two sets, and a package that never writes it; all or nothing (a protocol on a connection left out, in another schema too; a lockstep protocol needn't be annotated, and can't be; a list naming a set twice, or none; a value that isn't a name, a quoted name); a set's name (lowercase snake_case; a keyword of any target or an item of the connection module is fine, since generated code names a set `<set>_connection`, never escaped; a generated name already taken by a schema or a protocol is refused); what a set needs of its wire, `comline.handshake@2` or later with `comline.call@3`, per set (`comline.handshake@1`, `comline.call@2` and handshake `none` refused); a member's `@handshake` agreeing with its set's (name and wire parameters; policy parameters may differ), and a protocol in two sets pinning one; the `connections` table in `config.idp` (a set nothing uses, defaults from the package, a format per set); `annotations.connection.allowed = false` |
| `chain` | three packages, `c` depending on `b` depending on `a`: a type holding `a`'s unbounded value, used in `c`; the acceptance resolving `b` asks for `a`'s protocols too; and [chains](#chains): the path from `c`'s protocol to `a`'s value with what each package says (only `c` asked, or `b` too through a protocol of its own), two causes of which one is unacknowledged, a marker upstream that satisfies neither `c` nor `b`, and a marked struct that contains itself |

A case's `description` says what it shows, and for a refused reference the
fix its diagnostic carries (a case holds a compiler to the code and severity,
not to the fix). The `reference` codes, in
[the proposal](https://github.com/ComlineProject/docs/blob/main/docs/docs/proposals/use-paths-and-groups/relative-use.md#qualified-references):

| Code | When | Fix |
| --- | --- | --- |
| `reference::not-in-scope` | a bare name no `use` or declaration of the file brought in: `User` after only `use package::types`; or a path from a name in scope to nothing: `types::Nowhere` | add `use package::types::User`, or write `types::User` |
| `reference::qualifier-not-in-scope` | a qualified reference whose first segment is not a name in scope or a root: `types::User` after `use package::types::User` | write `User` (or add the `use` that brings the qualifier in) |
| `reference::defined-twice` | a name defined twice in a file: a `use`d item and a local declaration of the same name, or two `use`s bringing in the same name. An error the schema throws counts by its own name, whichever way a function writes it | rename one, or import with an alias (`use package::b::User as BUser`); a thrown error, where it is declared |
| `reference::ambiguous` | a name two `*`s bring in from different schemas, where it is used: `User` after `use package::a::*` and `use package::b::*`, both declaring `User`; a declaration or a `use` of the name decides it | `use` the one meant by its name (`use package::b::User`), or write its path |

Both `not-in-scope` codes also cover a name or a qualifier nothing declares
(`Nowhere`, `nope::types::User`); a fix that adds a `use` is offered only
where something declares it. Every error is reported, not only the first, so
a case that has two causes lists both codes. A config error (the
reserved dependency names) stops the build before the schemas are checked, as
in Rust, so no schema error is reported with it. A `use` that fails to resolve
(`import::unresolved`) still brings its name into scope, so it never cascades
into a `reference::not-in-scope` for the name. In a reference `parent::` and
`self::` mean what they mean in a `use`.

Each rule has a passing and a failing variant.

The `references` group is ahead of core where a constant, an error or a
validator is named, and where a path ends at nothing:
[core#298](https://github.com/ComlineProject/core/issues/298) implements those
cases, and core's runner fails them until then. The rest are those of the
[decision](https://github.com/ComlineProject/docs/blob/main/docs/docs/proposals/use-paths-and-groups/relative-use.md#qualified-references)
for types, which core implements.

### Named connection sets

Named sets of protocols, each with its own connection: `@connection = admin`
on a protocol, or a list (`@connection = [admin, public]`); a set is named by a bare identifier, never a string. The decision is
[core#300](https://github.com/ComlineProject/core/issues/300) and
[the proposal's answers](https://github.com/ComlineProject/docs/blob/main/docs/docs/proposals/named-connections/index.md#answers-so-far).
The `connection` codes are decided (core#300): one code a kind of error, and the reason in the message.

| Code | When | Fix |
| --- | --- | --- |
| `connection::unassigned` | a protocol that runs on a connection has no `@connection`, in a package where another has | add `@connection`, or remove it from the others |
| `connection::not-on-a-connection` | `@connection` on a protocol that runs on no connection (the lockstep `comline.call@1`) | remove `@connection` |
| `connection::bad-set-name` | a set's name that isn't lowercase `snake_case` (an uppercase letter, a trailing or doubled underscore). A keyword of a target or a name the connection module has (`serve`, `services`, ...) is fine: generated code names a set `<set>` + "connection" in the target's casing (`public_connection`, `PublicConnection`), never escaped, so there are no keyword lists | rename the set |
| `connection::name-taken` | a set whose generated name is already a name in the package: a schema named `<set>_connection` (set `shop` and `shop_connection.ids`), or a protocol named `<Set>Connection` (set `public` and `protocol PublicConnection`) | rename the set or the other |
| `connection::unsupported-wire` | a set whose handshake or envelope, its own or the package's, can't have sets; the message says which part. It is read from the facts of its handshake and envelope, not their names: the handshake's `schema_comparison` must be `per_protocol`, and the envelope's `protocol` `named`, `directions` `both` and `calls` `by_id`, so protocol numbers don't depend on position. Today that is `comline.handshake@2` or later with `comline.call@3`; `comline.handshake@1` (`whole_schema`: a change in one set would refuse every set) and `comline.call@2` (`calls = by_index`) are refused with any partner, and so is handshake `none` (no profile, no Hello: nothing enforces the set) | give the set `comline.handshake@2` and `comline.call@3` in `connections` |
| `connection::wire-mismatch` | a member's `@envelope` or `@handshake` that isn't its set's: the handshake's name and wire parameters (today `exchange`) must match, and its policy parameters (`scope`, `newer_consumer`, `same_version_differs`) may differ; includes a protocol in two sets whose wire differs that pins one | remove the member's own, or change the set's |
| `connection::unknown-set` | the `connections` table in `config.idp` names a set no protocol uses | remove the entry, or annotate a protocol |
| `connection::duplicate-set` | a list that names a set twice | name it once |
| `connection::empty-list` | `@connection = []`: it names no set (and isn't read as a protocol left out) | name at least one set |

A forbidden `@connection` (`annotations.connection.allowed = false`) is
`settings::forbidden`, as for any annotation: sets need no new key. A
`@connection` value that is neither a name nor a list of names is the existing
`validation::annotation-value-mismatch`. A set's wire defaults to the
package's `wire`, and the cases state the package's `wire.handshake`
wherever it matters, since its default depends on the protocols' envelopes. A
package's wire that no set uses is no error once every protocol is in a set.

A set allows one envelope, `comline.call@3`, so two sets can't differ in envelope, nor
can a member's `@envelope` differ from its set's without being refused as
unsupported on its own; the cases show a member's disagreement with its set,
and a protocol in two sets pinning one, through the handshake's `exchange`,
which both ends must agree on. An envelope that addresses calls by name
(JSON-RPC) runs on `comline.handshake@1`, so it can't have sets and needs no case.

The `connection` group is ahead of core, like `references`: core#301
implements it, and core's runner fails these cases until then. Its set-name
cases (a keyword, a module item and a taken name) follow the decision that core
keeps no keyword list for sets.

### To come

Cases for rules core doesn't implement yet, which go in when it does:
a `group` on a dependency's entry and the same package regrouped, and a kind of case for
formatting imports (
[specification#11](https://github.com/ComlineProject/specification/issues/11),
after core#284),
acknowledgements at the inner scopes (function, argument, field and type) in
a case of their own (the `chain` group uses the field and the type for the
packages that have no protocol), an outer scope covering an inner one,
`strict`, pinning an acceptance to a chain of packages and its invalidation,
and `unverified::unseen` (see [fail closed](#fail-closed)).

## Taking the cases

Vendor `compiler/cases/*.json` at a pinned revision of this repository, as core
does the size vectors (`core/tests/spec/`): a `REV` file with the commit, a
`vendor.sh --check` in CI that fails when the copy differs from it, and a test
that the `REV` is the `comline-catalog` revision core is pinned to, since the
cases name guarantees as the catalog does. `specs/gen/compiler.schema.json` is
the format as JSON Schema, for a reader that wants it; a reader ignores the
`$schema` each file names.

The files of a group are never split or renamed, and ids don't change. A
group or a case may be added, and a case's expected outcome changed, only as
the compiler's behaviour changes, in a pull request that says so.

## Writing a case

Cases are written in [`src/`](src), in CUE, where a package's files are
multi-line strings and a protocol's expected outcome a struct; the comment
at the top of [`src/lib.cue`](src/lib.cue) says how it becomes JSON. Run
`specs/check.sh` to regenerate `cases/`.

A case should have one cause: where two things are wrong at once, which one a
tool reports first can differ, so it isn't a good case. Derive the outcome from
the compiler's tests and code, and state in the pull request any you aren't
sure of.
