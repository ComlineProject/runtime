# Holds a compiler conformance file (`compiler/cases/<group>.json`) to what
# its schema (`#CompilerCases`) can't say: `specs/check.sh` runs this on
# each file, and fails on any line it prints.
#
#   - every case's id is `<group>/<name>`, and ids are unique;
#   - the case's package names are unique, `build` and every dependency name
#     one of them (not the package itself), and the dependencies have no cycle;
#   - a package's schema paths are unique, and its `config` declares each
#     dependency by path (`../<name>`), and accepts what `accept_unverified`
#     says;
#   - `expect` names each protocol of the package built, once, and no
#     others; a protocol's given-up guarantees and its acknowledged ones are
#     sets, and only those given up are acknowledged;
#   - an acknowledgement's reason is written in the package built;
#   - a protocol's chains are for a guarantee it gives up, each path once;
#     a chain's packages and its hops' are packages of the case, every hop's
#     has a link, the package built is asked, a package that is asked
#     acknowledges (the build succeeds), and the origin's reason is written in
#     one of the packages;
#   - diagnostics are unique;
#   - a build that fails says why: an error with a code, or text it contains.

def protocols_of($package):
  [$package.schemas[].text | scan("(?m)^protocol ([A-Za-z0-9_]+)") | .[0]];

def duplicates: group_by(.) | map(select(length > 1) | .[0]);

# Packages that remain after dropping the ones whose dependencies are all gone,
# until none is left or none can go: the cycle, if any.
def stuck($packages):
  reduce range(0; $packages | length + 1) as $_ (
    $packages;
    . as $left
    | ($left | map(.name)) as $names
    | map(select(any(.dependencies[].name; . as $d | $names | index($d))))
  );

. as $file
| .cases[]
| . as $case
| ($case.id) as $id
| (
    (if ($id | startswith($file.group + "/")) then empty else "\($id): not in group \($file.group)" end),
    ($case.packages | map(.name)) as $names
    | (
        ($names | duplicates | map("\($id): package \(.) twice") | .[]),
        (if ($names | index($case.build)) then empty else "\($id): builds \($case.build), which is no package" end),
        ($case.packages[] | . as $p
          | (
              ($p.dependencies[] | .name as $d
                | (if $d == $p.name then "\($id): \($p.name) depends on itself"
                   elif ($names | index($d)) then empty
                   else "\($id): \($p.name) depends on \($d), which is no package" end),
                  (if ($p.config | contains("path = \"../\($d)\"")) then empty
                   else "\($id): \($p.name)'s config doesn't declare \($d) by path" end),
                  ((.accept_unverified // {}) | to_entries[]
                   | (.key as $protocol | .value as $ids
                      | (if ($p.config | contains("\($protocol) = [" + ($ids | map("\"\(.)\"") | join(", ")) + "]"))
                         then empty
                         else "\($id): \($p.name)'s config doesn't accept \($protocol) for \($ids | join(", "))" end),
                        (if ($ids | length) == ($ids | unique | length) then empty
                         else "\($id): \($p.name) accepts a guarantee of \($protocol) twice" end)))),
              ($p.schemas | map(.path) | duplicates | map("\($id): \($p.name) has \(.) twice") | .[])
            )),
        (if (stuck($case.packages) | length) > 0
         then "\($id): packages depend on each other in a cycle: \(stuck($case.packages) | map(.name) | join(", "))"
         else empty end),
        ($case.packages[] | select(.name == $case.build) as $built
          | $case.expect as $expect
          | (
              ($expect.diagnostics | map(.code) | duplicates | map("\($id): diagnostic \(.) twice") | .[]),
              (if $expect.builds then
                 (protocols_of($built) | sort) as $declared
                 | ($expect.protocols | map(.name) | sort) as $listed
                 | (if $declared == $listed then empty
                    else "\($id): expects protocols \($listed | join(", ")), and \($built.name) declares \($declared | join(", "))" end),
                   ($expect.protocols[]
                    | . as $protocol
                    | (if (.given_up | length) == (.given_up | unique | length) then empty
                       else "\($id): \($protocol.name) gives up a guarantee twice" end),
                      ((.acknowledged // []) | map(.guarantee) as $acknowledged
                       | (if ($acknowledged | length) == ($acknowledged | unique | length) then empty
                          else "\($id): \($protocol.name) acknowledges a guarantee twice" end),
                         ($acknowledged[] | select(. as $g | $protocol.given_up | index($g) | not)
                          | "\($id): \($protocol.name) acknowledges \(.), which it doesn't give up")),
                      ((.acknowledged // [])[] | select(.reason != null)
                       | . as $a
                       | if ($built.schemas | any(.text | contains($a.reason))) or ($built.config | contains($a.reason)) then empty
                         else "\($id): \($protocol.name)'s reason for \($a.guarantee) isn't written in \($built.name)" end),
                      ((.chains // []) as $chains
                       | ($chains[] | select(. as $c | $protocol.given_up | index($c.guarantee) | not)
                          | "\($id): \($protocol.name) has a chain for \(.guarantee), which it doesn't give up"),
                         ($chains | map({guarantee, hops, cause}) | duplicates
                          | map("\($id): \($protocol.name) has the chain \(.hops | join(" -> ")) for \(.guarantee) twice") | .[]),
                         ($chains[] | . as $chain
                          | ($chain.packages | map(.package)) as $linked
                          | (if ($linked | length) == ($linked | unique | length) then empty
                             else "\($id): a chain of \($protocol.name) names a package twice" end),
                            ($linked[] | select(. as $n | $names | index($n) | not)
                             | "\($id): a chain of \($protocol.name) names \(.), which is no package"),
                            ($chain.hops[] | split("::")[0] as $n
                             | select(($names | index($n) | not) or ($linked | index($n) | not))
                             | "\($id): a hop of \($protocol.name) is in \($n), which is no package of the chain's"),
                            (if ($chain.packages | any(.package == $built.name and .asked)) then empty
                             else "\($id): \($built.name) is asked about every chain of its protocols, and \($protocol.name)'s doesn't say so" end),
                            ($chain.packages[] | select(.asked and (.acknowledged | not))
                             | "\($id): \(.package) is asked about a chain of \($protocol.name) and doesn't acknowledge it, so the build would fail"),
                            (if $chain.origin_reason == null then empty
                             elif ($case.packages | any(.schemas | any(.text | contains($chain.origin_reason)))) then empty
                             else "\($id): the origin's reason for a chain of \($protocol.name) isn't written in any package" end))))
               else
                 (if ($expect.diagnostics | length) > 0 or (($expect.error_contains // []) | length) > 0 then empty
                  else "\($id): fails and says neither an error nor text it contains" end)
               end)
            ))
      )
  )
