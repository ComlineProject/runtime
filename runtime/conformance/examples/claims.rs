// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `claims`: the corpus asked of a process that speaks the ops protocol, as
//! that target's claims report. For a build of `comline-reference` that can't
//! run the tests itself: one on bare metal, under QEMU.
//!
//! ```text
//! cargo run -p comline-runtime-conformance --example claims -- <report> <target> <command>...
//! ```
//!
//! It asks what a case asks of any implementation (`runner::questions`), so
//! less than the tests do of `comline-runtime` in process (`run`).
//!
//! Nothing here is claimed by hand, and a mismatch is written as readily as a
//! pass. A process that stops short leaves no report.
//!
//! | A feature's cases | Its claim |
//! |---|---|
//! | All passed | `supported`, at the level `passes`, proven by them |
//! | None implemented | `unsupported` |
//! | Anything else | `partial`: proven by those that passed, the others failing |

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufReader;
use std::path::Path;
use std::process::{exit, Command, Stdio};

use comline_runtime_conformance::runner::{load_corpus, run_all, version, Lines};
use comline_runtime_conformance::{render, Case, Outcome, Support};
use langsframew_runner::claims::{self, Claim, State, Subject};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [path, target, command @ ..] = args.as_slice() else {
        fail(USAGE)
    };
    if command.is_empty() {
        fail(USAGE)
    }
    if let Err(why) = report(Path::new(path), target, command) {
        fail(&why)
    }
}

const USAGE: &str = "usage: claims <report> <target> <command>...";

fn fail(why: &str) -> ! {
    eprintln!("claims: {why}");
    exit(1)
}

fn report(path: &Path, target: &str, command: &[String]) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let corpus = load_corpus(&root.join("spec"))?;
    let support = std::fs::read(root.join("support/rust.json")).map_err(|e| e.to_string())?;
    let support: Support = serde_json::from_slice(&support).map_err(|e| e.to_string())?;

    let mut process = Command::new(&command[0])
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", command[0]))?;
    let input = process.stdin.take().expect("piped");
    let output = process.stdout.take().expect("piped");
    let mut lines = Lines::new(input, BufReader::new(output));

    println!("{target}: {}", version(&mut lines)?);
    let cases: Vec<&Case> = corpus.vectors.iter().flat_map(|v| &v.cases).collect();
    let outcomes = run_all(&cases, &mut lines)?;
    drop(lines);
    let status = process.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{} ended with {status}", command[0]));
    }

    let mut subject = Subject {
        name: support.runtime,
        axes: [("target".to_string(), target.to_string())].into(),
        ..Default::default()
    };
    for feature in support.support.keys() {
        let vectors = corpus
            .vectors
            .iter()
            .find(|v| &v.feature == feature)
            .filter(|v| !v.cases.is_empty())
            .ok_or_else(|| format!("`{feature}` has no cases"))?;
        let ran: Vec<(&str, &Outcome)> = vectors
            .cases
            .iter()
            .map(|c| (c.id.as_str(), &outcomes[&c.id]))
            .collect();
        for (id, outcome) in &ran {
            if let Outcome::Fail(why) = outcome {
                println!("{id}: {why}");
            }
        }
        let claim = claim(&ran);
        println!(
            "{target} {feature}: {}, {} of {} passed",
            claim.state.as_str(),
            claim.proven_by.len(),
            ran.len()
        );
        subject.claims.insert(feature.clone(), claim);
    }

    let report = claims::report(None, None, None, None, &[subject], &BTreeMap::new());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, render(&report)).map_err(|e| format!("{}: {e}", path.display()))
}

/// What a feature's cases came to.
fn claim(ran: &[(&str, &Outcome)]) -> Claim {
    let mut claim = Claim::new(State::Supported);
    let mut missing = BTreeSet::new();
    for (id, outcome) in ran {
        match outcome {
            Outcome::Pass => claim.proven_by.push(id.to_string()),
            Outcome::Fail(_) => claim.failing.push(id.to_string()),
            Outcome::NotImplemented(what) => {
                missing.insert(what.as_str());
                claim.failing.push(id.to_string());
            }
        }
    }
    if ran
        .iter()
        .all(|(_, o)| matches!(o, Outcome::NotImplemented(_)))
    {
        claim.state = State::Unsupported;
        claim.failing.clear();
    } else if !claim.failing.is_empty() {
        claim.state = State::Partial;
    } else {
        claim.level = Some("passes".into());
    }
    if !missing.is_empty() {
        let missing: Vec<&str> = missing.into_iter().collect();
        claim.note = Some(format!("Not in this build: {}.", missing.join("; ")));
    }
    claim
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claim_is_what_the_cases_came_to() {
        let (pass, fail) = (Outcome::Pass, Outcome::Fail("wrong".into()));
        let missing = Outcome::NotImplemented("format `x@1`".into());

        let all = claim(&[("a/1", &pass), ("a/2", &pass)]);
        assert_eq!(
            (all.state, all.level.as_deref()),
            (State::Supported, Some("passes"))
        );
        assert_eq!(
            (all.proven_by.len(), all.failing.len(), all.note),
            (2, 0, None)
        );

        let none = claim(&[("a/1", &missing), ("a/2", &missing)]);
        assert_eq!((none.state, none.level), (State::Unsupported, None));
        assert!(none.proven_by.is_empty() && none.failing.is_empty());
        assert_eq!(
            none.note.as_deref(),
            Some("Not in this build: format `x@1`.")
        );

        for other in [&fail, &missing] {
            let some = claim(&[("a/1", &pass), ("a/2", other)]);
            assert_eq!((some.state, some.level), (State::Partial, None));
            assert_eq!(
                (some.proven_by, some.failing),
                (vec!["a/1".into()], vec!["a/2".to_string()])
            );
        }
    }
}
