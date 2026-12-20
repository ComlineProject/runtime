// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A conformance harness: run a corpus of cases against any implementation
//! and judge what it answers.
//!
//! A [`Case`] poses questions fixed by the case alone, never by earlier
//! answers, so a caller can send all of them in one go and judge afterwards:
//! an untrusted process can run once, with a time limit and an output cap.
//! An [`Implementation`] answers them: in process, or a process speaking
//! newline-delimited JSON on stdin and stdout ([`Lines`]). A claim names the
//! cases that prove it, and holds when every one of them passed
//! ([`passed`]).
//!
//! What the questions, answers and cases are is the user's: this crate only
//! runs them.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use serde_json::{json, Value as Json};

/// What running one case against an implementation gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail(String),
    /// The implementation has no implementation of something the case
    /// needs: an unsupported feature, not a wrong answer.
    NotImplemented(String),
}

/// One case of a corpus.
pub trait Case {
    type Question;
    type Answer;

    /// Unique in its corpus; `<feature>/<name>` by convention.
    fn id(&self) -> &str;

    /// The questions the case poses, in order. [`Case::judge`] takes their
    /// answers in the same order.
    fn questions(&self) -> Vec<Self::Question>;

    /// Judges the case by the answers to its questions.
    fn judge(&self, answers: &[Self::Answer]) -> Outcome;
}

/// Something that answers questions.
pub trait Implementation<Q, A> {
    /// Answers each question, in order. `Err` when the implementation
    /// can't answer at all (it died, or replied out of protocol).
    fn answer(&mut self, questions: &[Q]) -> Result<Vec<A>, String>;
}

/// A question as a request line's object, carrying `id`.
pub trait Request {
    fn request(&self, id: Json) -> Json;
}

/// An answer read from a reply object, with the reply's `id`.
pub trait Reply: Sized {
    fn parse(reply: &Json) -> Result<(Json, Self), String>;
}

/// An implementation over newline-delimited JSON: requests written to
/// `input`, a reply line read from `output` for each. For a process, its
/// stdin and stdout. Each call sends its questions as one batch line (an
/// array of requests, ids counting up), and reads one array of replies.
pub struct Lines<W, R> {
    pub input: W,
    pub output: R,
    next_id: u64,
}

impl<W: Write, R: BufRead> Lines<W, R> {
    pub fn new(input: W, output: R) -> Self {
        Lines {
            input,
            output,
            next_id: 0,
        }
    }

    /// Writes one request line and reads one reply line.
    pub fn round_trip(&mut self, request: &Json) -> Result<Json, String> {
        let io = |e: std::io::Error| format!("the implementation's pipe: {e}");
        writeln!(self.input, "{request}").map_err(io)?;
        self.input.flush().map_err(io)?;
        let mut line = String::new();
        if self.output.read_line(&mut line).map_err(io)? == 0 {
            return Err("the implementation closed its output".into());
        }
        serde_json::from_str(&line).map_err(|e| format!("a reply that isn't JSON ({e}): {line}"))
    }
}

impl<W: Write, R: BufRead, Q: Request, A: Reply> Implementation<Q, A> for Lines<W, R> {
    fn answer(&mut self, questions: &[Q]) -> Result<Vec<A>, String> {
        let first = self.next_id;
        self.next_id += questions.len() as u64;
        let batch: Vec<Json> = questions
            .iter()
            .enumerate()
            .map(|(i, q)| q.request(json!(first + i as u64)))
            .collect();
        let replies = self.round_trip(&Json::Array(batch))?;
        let replies = replies
            .as_array()
            .ok_or_else(|| format!("a batch got {replies}"))?;
        if replies.len() != questions.len() {
            return Err(format!(
                "a batch of {} got {} replies",
                questions.len(),
                replies.len()
            ));
        }
        replies
            .iter()
            .enumerate()
            .map(|(i, reply)| {
                let (id, answer) = A::parse(reply)?;
                if id != json!(first + i as u64) {
                    return Err(format!("reply {i} has id {id}"));
                }
                Ok(answer)
            })
            .collect()
    }
}

/// Runs each case against `implementation`, one batch per case: every
/// outcome, by case id.
pub fn run_all<C: Case>(
    cases: &[&C],
    implementation: &mut impl Implementation<C::Question, C::Answer>,
) -> Result<BTreeMap<String, Outcome>, String> {
    cases
        .iter()
        .map(|case| {
            let answers = implementation.answer(&case.questions())?;
            Ok((case.id().to_string(), case.judge(&answers)))
        })
        .collect()
}

/// The cases a claim names in `proven_by`, when every one exists (`case`
/// finds it) and passed (`outcomes`, from [`run_all`]); else why not. A
/// claim naming no case gives none, which the caller decides about.
pub fn passed<'a, C>(
    proven_by: &[String],
    case: impl Fn(&str) -> Option<&'a C>,
    outcomes: &BTreeMap<String, Outcome>,
) -> Result<Vec<&'a C>, String> {
    proven_by
        .iter()
        .map(|id| {
            let c = case(id).ok_or_else(|| format!("names unknown case `{id}`"))?;
            match outcomes.get(id) {
                Some(Outcome::Pass) => Ok(c),
                Some(Outcome::Fail(_)) => Err(format!("case `{id}` failed")),
                Some(Outcome::NotImplemented(what)) => {
                    Err(format!("case `{id}` not implemented: {what}"))
                }
                None => Err(format!("case `{id}` wasn't run")),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A case asking for a word's length.
    #[derive(Debug)]
    struct Len(&'static str, usize);

    impl Case for Len {
        type Question = String;
        type Answer = usize;

        fn id(&self) -> &str {
            self.0
        }

        fn questions(&self) -> Vec<String> {
            vec![self.0.rsplit('/').next().unwrap().to_string()]
        }

        fn judge(&self, answers: &[usize]) -> Outcome {
            match answers {
                [n] if *n == self.1 => Outcome::Pass,
                [n] => Outcome::Fail(format!("{n}, expected {}", self.1)),
                _ => Outcome::Fail("not one answer".into()),
            }
        }
    }

    impl Request for String {
        fn request(&self, id: Json) -> Json {
            json!({ "id": id, "word": self })
        }
    }

    impl Reply for usize {
        fn parse(reply: &Json) -> Result<(Json, Self), String> {
            let len = reply["len"].as_u64().ok_or("no `len`")?;
            Ok((reply["id"].clone(), len as usize))
        }
    }

    struct Counter;

    impl Implementation<String, usize> for Counter {
        fn answer(&mut self, questions: &[String]) -> Result<Vec<usize>, String> {
            Ok(questions.iter().map(String::len).collect())
        }
    }

    #[test]
    fn cases_are_judged_by_their_answers() {
        let cases = [Len("len/abc", 3), Len("len/ab", 3)];
        let outcomes = run_all(&cases.iter().collect::<Vec<_>>(), &mut Counter).unwrap();
        assert_eq!(outcomes["len/abc"], Outcome::Pass);
        assert_eq!(outcomes["len/ab"], Outcome::Fail("2, expected 3".into()));
    }

    #[test]
    fn a_claim_holds_when_every_case_it_names_passed() {
        let cases = [Len("len/abc", 3), Len("len/ab", 3)];
        let outcomes = run_all(&cases.iter().collect::<Vec<_>>(), &mut Counter).unwrap();
        let case = |id: &str| cases.iter().find(|c| c.0 == id);
        let ids = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            passed(&ids(&["len/abc"]), case, &outcomes).unwrap().len(),
            1
        );
        assert_eq!(
            passed(&ids(&["len/abc", "len/ab"]), case, &outcomes).unwrap_err(),
            "case `len/ab` failed"
        );
        assert!(passed(&ids(&["len/x"]), case, &outcomes)
            .unwrap_err()
            .contains("unknown case"));
    }

    #[test]
    fn lines_sends_a_batch_and_reads_its_replies() {
        let reply = b"[{\"id\":0,\"len\":3},{\"id\":1,\"len\":2}]\n";
        let mut lines = Lines::new(Vec::new(), &reply[..]);
        let answers: Vec<usize> = lines
            .answer(&["abc".to_string(), "ab".to_string()])
            .unwrap();
        assert_eq!(answers, [3, 2]);
        assert_eq!(
            String::from_utf8(lines.input).unwrap(),
            "[{\"id\":0,\"word\":\"abc\"},{\"id\":1,\"word\":\"ab\"}]\n"
        );

        let mut lines = Lines::new(Vec::new(), &b"[{\"id\":5,\"len\":3}]\n"[..]);
        let wrong: Result<Vec<usize>, _> = lines.answer(&["abc".to_string()]);
        assert_eq!(wrong.unwrap_err(), "reply 0 has id 5");
    }
}
