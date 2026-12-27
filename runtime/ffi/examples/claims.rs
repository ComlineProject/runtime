// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `claims`: what the C and Node harnesses found, as the C ABI's claims report,
//! one column of the Observatory's wire matrix per target.
//!
//! ```text
//! cargo run -p comline-runtime-ffi --example claims -- <report> <commit> <target>=<results>...
//! ```
//!
//! Nothing here is claimed by hand: a claim is what the cases came to, on the
//! commit given. It publishes a mismatch as readily as a pass, so it's no gate;
//! a harness fails on one itself.
//!
//! # The results
//!
//! What a harness writes of the cases `export_vectors` gave it
//! (`vectors <dir> <results>` from C, `COMLINE_RESULTS` from Node):
//!
//! ```text
//! comline-ffi-results 1
//! <case id> passed | failed | unmapped
//! …
//! end <count>
//! ```
//!
//! `1` is the format's version. `passed` is any way through the ABI
//! `tests/vectors.rs` counts as one, and `unmapped` a case no ABI operation
//! does, which the ABI was checked to refuse. A file holds each exported case
//! once and no other, and the line that ends it, or there is no report: a
//! harness that stopped short proves nothing.
//!
//! A target may be given several files (the C harness's, against each
//! library). A case has their result when they agree, and failed when they
//! don't.
//!
//! # The claims
//!
//! The subject is `c-abi`, in the specification's `protocol-core` role, so it
//! claims that role's features and no others.
//!
//! | A feature's cases | Its claim |
//! |---|---|
//! | All passed | `supported`, proven by them: at the level `fuzzed` on the target the ABI is fuzzed on, for a feature that is, and at `passes` otherwise |
//! | All unmapped | `unsupported` |
//! | Anything else | `partial`: proven by those that passed, the others failing |

#[path = "../tests/common/cases.rs"]
mod cases;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use langsframew_runner::claims::{self, Claim, State, Subject};
use serde_json::Value as Json;

/// The subject's name: its columns are `c-abi` on each target.
const SUBJECT: &str = "c-abi";

/// The role it fills in the specification's catalog.
const ROLE: &str = "protocol-core";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, commit, targets) = match args.as_slice() {
        [path, commit, targets @ ..] if !targets.is_empty() => (Path::new(path), commit, targets),
        _ => fail("usage: claims <report> <commit> <target>=<results>..."),
    };
    let mut files: BTreeMap<&str, Vec<File>> = BTreeMap::new();
    for arg in targets {
        let (target, name) = arg
            .split_once('=')
            .unwrap_or_else(|| fail(&format!("{arg}: not <target>=<results>")));
        let text = std::fs::read_to_string(name).unwrap_or_else(|e| fail(&format!("{name}: {e}")));
        files.entry(target).or_default().push(File { name, text });
    }
    let report = report(commit, &files).unwrap_or_else(|why| fail(&why));
    let text = serde_json::to_string_pretty(&report).expect("a report is JSON") + "\n";
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).unwrap_or_else(|e| fail(&format!("{}: {e}", dir.display())));
    }
    std::fs::write(path, text).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
    print!("{}", summary(&report));
}

fn fail(why: &str) -> ! {
    eprintln!("claims: {why}");
    std::process::exit(1)
}

/// A harness's results file.
struct File<'a> {
    name: &'a str,
    text: String,
}

/// What a case came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ran {
    Passed,
    Failed,
    Unmapped,
}

/// The report on `commit`, from each target's results.
fn report(commit: &str, targets: &BTreeMap<&str, Vec<File>>) -> Result<Json, String> {
    if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{commit}: not a commit"));
    }
    let features = role()?;
    let exported: BTreeMap<&str, Vec<String>> = cases::FILES
        .iter()
        .map(|f| {
            (
                *f,
                cases::vectors(f).cases.into_iter().map(|c| c.id).collect(),
            )
        })
        .collect();
    let replayed: Vec<&str> = exported.keys().copied().collect();
    if features != replayed {
        return Err(format!(
            "the `{ROLE}` role has {features:?}, and the harnesses replay {replayed:?}"
        ));
    }
    let ids: BTreeSet<&str> = exported.values().flatten().map(String::as_str).collect();
    let subjects: Vec<Subject> = targets
        .iter()
        .map(|(target, files)| {
            let ran = agreed(files, &ids)?;
            Ok(Subject {
                name: SUBJECT.into(),
                role: Some(ROLE.into()),
                axes: [("target".to_string(), target.to_string())].into(),
                claims: exported
                    .iter()
                    .map(|(feature, ids)| (feature.to_string(), claim(feature, ids, &ran, target)))
                    .collect(),
            })
        })
        .collect::<Result<_, String>>()?;
    Ok(claims::report(
        Some(commit),
        None,
        None,
        None,
        &subjects,
        &BTreeMap::new(),
    ))
}

/// The role's features, sorted, from the vendored catalog.
fn role() -> Result<Vec<String>, String> {
    let catalog: Json = serde_json::from_str(include_str!("../../conformance/spec/features.json"))
        .map_err(|e| format!("features.json: {e}"))?;
    let role = catalog["role"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|role| role["id"] == ROLE)
        .ok_or(format!("features.json has no role `{ROLE}`"))?;
    let mut features: Vec<String> = role["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f.as_str().map(String::from))
        .collect();
    features.sort();
    Ok(features)
}

/// What each of the exported cases (`ids`) came to, in every one of `files`.
fn agreed(files: &[File], ids: &BTreeSet<&str>) -> Result<BTreeMap<String, Ran>, String> {
    let mut all: BTreeMap<String, Ran> = BTreeMap::new();
    for file in files {
        let name = file.name;
        let ran = read(&file.text).map_err(|why| format!("{name}: {why}"))?;
        if let Some(id) = ids.iter().find(|id| !ran.contains_key(**id)) {
            return Err(format!("{name}: `{id}` has no result"));
        }
        if let Some(id) = ran.keys().find(|id| !ids.contains(id.as_str())) {
            return Err(format!("{name}: `{id}` isn't a case of the vectors"));
        }
        for (id, ran) in ran {
            all.entry(id)
                .and_modify(|so_far| {
                    if *so_far != ran {
                        *so_far = Ran::Failed;
                    }
                })
                .or_insert(ran);
        }
    }
    Ok(all)
}

/// Reads a results file: by case, what it came to.
fn read(text: &str) -> Result<BTreeMap<String, Ran>, String> {
    let body = text
        .strip_prefix("comline-ffi-results 1\n")
        .ok_or("not version 1 results")?;
    let (lines, end) = body
        .strip_suffix('\n')
        .map(|body| body.rsplit_once('\n').unwrap_or(("", body)))
        .ok_or("cut short")?;
    let count: usize = end
        .strip_prefix("end ")
        .and_then(|n| n.parse().ok())
        .ok_or("cut short: the last line isn't `end <count>`")?;
    let mut ran = BTreeMap::new();
    for line in lines.lines() {
        let (id, word) = line.split_once(' ').ok_or(format!("malformed: {line}"))?;
        let result = match word {
            "passed" => Ran::Passed,
            "failed" => Ran::Failed,
            "unmapped" => Ran::Unmapped,
            _ => return Err(format!("malformed: {line}")),
        };
        if ran.insert(id.to_string(), result).is_some() {
            return Err(format!("`{id}` has two results"));
        }
    }
    if ran.len() != count {
        return Err(format!("{} results, and it ends with {count}", ran.len()));
    }
    Ok(ran)
}

/// A feature's claim: what its cases (`ids`) came to on `target`.
fn claim(feature: &str, ids: &[String], ran: &BTreeMap<String, Ran>, target: &str) -> Claim {
    let all = |want: Ran| ids.iter().all(|id| ran[id] == want);
    let mut claim = Claim::new(if all(Ran::Passed) {
        State::Supported
    } else if all(Ran::Unmapped) {
        State::Unsupported
    } else {
        State::Partial
    });
    if claim.state != State::Unsupported && target == FUZZED_TARGET {
        claim.fuzzed_by = fuzzed_by(feature).iter().map(|k| k.to_string()).collect();
    }
    if claim.state == State::Supported {
        let fuzzed = !claim.fuzzed_by.is_empty();
        claim.level = Some(if fuzzed { "fuzzed" } else { "passes" }.into());
    }
    if claim.state != State::Unsupported {
        let (passed, others) = ids.iter().cloned().partition(|id| ran[id] == Ran::Passed);
        (claim.proven_by, claim.failing) = (passed, others);
    }
    claim.note = note(feature).map(String::from);
    claim
}

/// The target the fuzz jobs run on (`.github/workflows/fuzz.yml`), as the
/// report names it. A clean run there says nothing of the others.
const FUZZED_TARGET: &str = "x86_64-linux";

/// What exercises a feature through the ABI in the fuzz report: targets of
/// `runtime/fuzz`, and the differential test's property. The Observatory
/// grants `fuzzed` only if they ran clean.
fn fuzzed_by(feature: &str) -> &'static [&'static str] {
    match feature {
        "handshake-2" => &["ffi_handshake2"],
        "handshake-1" | "outcome" | "envelope-call2" | "envelope-call3" | "envelope-jsonrpc"
        | "stream" => &[
            "ffi_feed",
            "ffi_vs_core",
            "proptest/the_abi_agrees_with_the_core",
        ],
        _ => &[],
    }
}

/// What a reader of a feature's claim should know of how the ABI does it.
fn note(feature: &str) -> Option<&'static str> {
    match feature {
        "envelope-call1" => Some(
            "A connection speaks only the connection envelopes: the ABI refuses comline.call@1.",
        ),
        "stream" => Some(
            "A connection's frame limit stops 4 bytes short of a u32's, so it can't be given \
             prefix-u32-max's. It writes only frames of its own: the prefixes of shorter ones, \
             and the streams to split, are proven by reading them.",
        ),
        _ => None,
    }
}

/// The report in a few lines, for the log.
fn summary(report: &Json) -> String {
    let mut out = String::new();
    for subject in report["subjects"].as_array().into_iter().flatten() {
        let target = subject["axes"]["target"].as_str().unwrap_or_default();
        for (feature, claim) in subject["claims"].as_object().into_iter().flatten() {
            let count = |list: &str| claim[list].as_array().map_or(0, Vec::len);
            let state = claim["state"].as_str().unwrap_or_default();
            let (passed, failing) = (count("proven_by"), count("failing"));
            out += &format!("{target} {feature}: {state}, {passed} passed, {failing} failing\n");
        }
    }
    out
}

// Not under Miri: there's no `unsafe` to check, and reading every vector for each
// report takes it minutes.
#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    /// A complete results file, each case's word given by `word`.
    fn results(word: impl Fn(&str) -> &'static str) -> String {
        let ids: Vec<String> = cases::FILES
            .iter()
            .flat_map(|f| cases::vectors(f).cases)
            .map(|c| c.id)
            .collect();
        let lines: String = ids
            .iter()
            .map(|id| format!("{id} {}\n", word(id)))
            .collect();
        format!("comline-ffi-results 1\n{lines}end {}\n", ids.len())
    }

    /// What the harnesses find: `comline.call@1` and one limit are outside the ABI.
    fn usual(id: &str) -> &'static str {
        if id.starts_with("envelope-call1/") || id == "stream/prefix-u32-max" {
            "unmapped"
        } else {
            "passed"
        }
    }

    fn of(files: Vec<String>) -> Result<Json, String> {
        on("wasm32", files)
    }

    fn on(target: &str, files: Vec<String>) -> Result<Json, String> {
        let files = files
            .into_iter()
            .map(|text| File {
                name: "results",
                text,
            })
            .collect();
        report(COMMIT, &[(target, files)].into())
    }

    fn claim_of(report: &Json, feature: &str) -> Json {
        report["subjects"][0]["claims"][feature].clone()
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn a_claim_is_what_the_cases_came_to() {
        let report = of(vec![results(usual)]).unwrap();
        let subject = &report["subjects"][0];
        assert_eq!(report["commit"], COMMIT);
        assert_eq!(subject["name"], "c-abi");
        assert_eq!(subject["role"], "protocol-core");
        assert_eq!(subject["axes"]["target"], "wasm32");
        assert_eq!(
            subject["claims"].as_object().unwrap().len(),
            cases::FILES.len()
        );

        let all: Vec<String> = cases::vectors("outcome")
            .cases
            .into_iter()
            .map(|c| c.id)
            .collect();
        let outcome = claim_of(&report, "outcome");
        assert_eq!(
            (&outcome["state"], &outcome["level"]),
            (&"supported".into(), &"passes".into())
        );
        assert_eq!(
            (&outcome["proven_by"], &outcome["failing"]),
            (&all.into(), &Json::Array(vec![]))
        );

        let call1 = claim_of(&report, "envelope-call1");
        assert_eq!(
            (&call1["state"], &call1["level"]),
            (&"unsupported".into(), &Json::Null)
        );
        assert_eq!(
            (&call1["proven_by"], &call1["failing"]),
            (&Json::Array(vec![]), &Json::Array(vec![]))
        );

        let stream = claim_of(&report, "stream");
        assert_eq!(
            (&stream["state"], &stream["level"]),
            (&"partial".into(), &Json::Null)
        );
        assert_eq!(
            stream["failing"],
            serde_json::json!(["stream/prefix-u32-max"])
        );
        let passed = stream["proven_by"].as_array().unwrap().len();
        assert_eq!(passed, cases::vectors("stream").cases.len() - 1);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn only_the_fuzzed_targets_claims_name_what_fuzzes_them() {
        let fuzzed = on(FUZZED_TARGET, vec![results(usual)]).unwrap();
        let elsewhere = of(vec![results(usual)]).unwrap();
        for (feature, level) in [
            ("handshake-2", "fuzzed".into()),
            ("outcome", "fuzzed".into()),
            ("name-hash", "passes".into()),
            ("stream", Json::Null),
            ("envelope-call1", Json::Null),
        ] {
            assert_eq!(claim_of(&fuzzed, feature)["level"], level, "{feature}");
            assert_eq!(claim_of(&elsewhere, feature)["fuzzed_by"], Json::Null);
            assert_ne!(claim_of(&elsewhere, feature)["level"], "fuzzed");
        }
        assert_eq!(
            claim_of(&fuzzed, "handshake-2")["fuzzed_by"],
            serde_json::json!(["ffi_handshake2"])
        );
    }

    /// A key that's no target or property would take the claim to `passes`.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn what_fuzzes_a_feature_exists() {
        let targets = include_str!("../../fuzz/Cargo.toml");
        let properties = include_str!("../tests/differential.rs");
        for key in cases::FILES.iter().flat_map(|feature| fuzzed_by(feature)) {
            let exists = match key.strip_prefix("proptest/") {
                Some(property) => properties.contains(&format!("    fn {property}(")),
                None => targets.contains(&format!("path = \"fuzz_targets/{key}.rs\"")),
            };
            assert!(exists, "no fuzz target or property test `{key}`");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn a_case_that_fails_is_claimed_as_failing() {
        let broken = results(|id| {
            if id == "outcome/fault" {
                "failed"
            } else {
                usual(id)
            }
        });
        assert!(broken.contains("outcome/fault failed"));
        let alone = of(vec![broken.clone()]).unwrap();
        // One library of two is enough, whichever comes first.
        let either = [
            of(vec![broken.clone(), results(usual)]).unwrap(),
            of(vec![results(usual), broken]).unwrap(),
        ];
        for report in [alone].iter().chain(&either) {
            let claim = claim_of(report, "outcome");
            assert_eq!(claim["state"], "partial");
            assert_eq!(claim["failing"], serde_json::json!(["outcome/fault"]));
            let proven = claim["proven_by"].as_array().unwrap();
            assert!(!proven.contains(&"outcome/fault".into()) && !proven.is_empty());
        }
        // A case that passes with one and isn't mapped with the other did neither.
        let unmapped = results(|id| {
            if id == "outcome/fault" {
                "unmapped"
            } else {
                usual(id)
            }
        });
        let claim = claim_of(&of(vec![results(usual), unmapped]).unwrap(), "outcome");
        assert_eq!(claim["failing"], serde_json::json!(["outcome/fault"]));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn results_that_arent_whole_make_no_report() {
        let whole = results(usual);
        let (cut, last) = whole.trim_end().rsplit_once('\n').unwrap();
        let count: usize = last.strip_prefix("end ").unwrap().parse().unwrap();
        let without = |line: &str| {
            let text = whole.replace(line, "");
            assert_ne!(text, whole);
            text.replace(last, &format!("end {}", count - 1))
        };
        let with = |line: &str| whole.replace(last, &format!("{line}\nend {}", count + 1));
        for (text, why) in [
            (String::new(), "not version 1 results"),
            (
                whole.replace("results 1", "results 2"),
                "not version 1 results",
            ),
            ("comline-ffi-results 1\n".into(), "cut short"),
            (format!("{cut}\n"), "cut short"),
            (whole.trim_end().into(), "cut short"),
            (whole.replace(last, "end 1"), "it ends with 1"),
            (
                without("outcome/fault passed\n"),
                "`outcome/fault` has no result",
            ),
            (
                with("outcome/more passed"),
                "`outcome/more` isn't a case of the vectors",
            ),
            (
                with("outcome/fault passed"),
                "`outcome/fault` has two results",
            ),
            (
                with("outcome/more skipped"),
                "malformed: outcome/more skipped",
            ),
        ] {
            let error = of(vec![results(usual), text]).unwrap_err();
            assert!(error.contains(why), "{error:?}, expected {why:?}");
        }
        assert!(report("main", &BTreeMap::new()).is_err());
    }
}
