//! An observer that keeps a line per observation, so a test can say what a
//! connection reported, in order.

use comline_runtime::contract::ConnectionId;
use comline_runtime::observe::{Direction, Observation, Observer};

#[derive(Debug, Clone, Default)]
pub struct Lines {
    pub connection: Option<ConnectionId>,
    pub lines: Vec<String>,
}

impl Observer for Lines {
    fn observe(&mut self, connection: ConnectionId, observation: &Observation<'_>) {
        // One id, from the handshake's start on.
        assert_eq!(*self.connection.get_or_insert(connection), connection);
        self.lines.push(line(observation));
    }
}

fn line(observation: &Observation<'_>) -> String {
    match *observation {
        Observation::HandshakeStarted {
            name,
            local,
            package,
        } => {
            let started = format!("handshake {name} started for {:#x}", local.ir_hash);
            match package {
                Some(p) => {
                    let (id, v) = (p.package_id.to_hex(), p.version);
                    let (major, minor, patch) = (v.major, v.minor, v.patch);
                    format!("{started}, package {id} {major}.{minor}.{patch} {:?}", p.pre)
                }
                None => started,
            }
        }
        Observation::HandshakeDone { agreed } => match agreed {
            Some(agreed) => format!("handshake done, {} protocols", agreed.protocols.len()),
            None => "handshake done".into(),
        },
        Observation::HandshakeFailed { error } => format!("handshake failed: {error:?}"),
        Observation::Frame {
            direction, bytes, ..
        } => {
            assert_eq!(bytes, None, "it didn't ask for payloads");
            match direction {
                Direction::Sent => "frame sent".into(),
                Direction::Received => "frame received".into(),
            }
        }
        Observation::TransportFailed { error, .. } => format!("transport failed: {error:?}"),
        Observation::Closed => "closed".into(),
        Observation::Encoding => "encoding".into(),
        Observation::CallSent {
            request_id,
            one_way,
            ..
        } => match one_way {
            true => format!("one-way {request_id} sent"),
            false => format!("call {request_id} sent"),
        },
        Observation::ReplyReceived {
            request_id,
            outcome,
        } => format!("call {request_id} answered: {outcome:?}"),
        Observation::CallFailed {
            request_id: Some(request_id),
            error,
        } => format!("call {request_id} failed: {error:?}"),
        Observation::CallFailed {
            request_id: None,
            error,
        } => format!("call failed: {error:?}"),
        Observation::CallAbandoned { request_id } => format!("call {request_id} abandoned"),
        Observation::RequestReceived {
            request_id,
            protocol,
            call,
        } => format!("request {request_id} for {protocol:?} {call:?}"),
        Observation::Handled {
            request_id,
            outcome,
        } => format!("request {request_id} handled: {outcome:?}"),
        Observation::Recovered {
            request_id,
            recovery,
        } => format!("request {request_id} recovered: {recovery:?}"),
        Observation::StaleReply => "stale reply".into(),
        Observation::FrameRefused { error } => format!("frame refused: {error:?}"),
        Observation::CutOff { error } => format!("cut off: {error:?}"),
        _ => unreachable!("an observation this test doesn't know"),
    }
}
