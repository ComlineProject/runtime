use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::str;

use serde::Deserialize;

use super::*;
use crate::contract::SerializationCause;
#[cfg(feature = "std")]
use crate::format::Json;

/// Without `std` there is no [`crate::format::Json`]: a stand-in that
/// writes what it does, through `serde_json`'s `alloc` API.
#[cfg(not(feature = "std"))]
struct Json;

#[cfg(not(feature = "std"))]
impl WireFormat for Json {
    fn name(&self) -> &'static str {
        crate::contract::FORMAT_JSON
    }

    fn encode<T: Serialize + ?Sized>(
        &self,
        value: &T,
        out: &mut dyn BufMut,
    ) -> Result<(), RuntimeError> {
        let bytes = serde_json::to_vec(value).map_err(|_| RuntimeError::Encode {
            cause: SerializationCause::Other,
        })?;
        out.put_slice(&bytes);
        Ok(())
    }

    fn decode<'de, T: Deserialize<'de>>(&self, bytes: &'de [u8]) -> Result<T, RuntimeError> {
        serde_json::from_slice(bytes).map_err(|_| RuntimeError::Decode {
            cause: SerializationCause::Other,
        })
    }
}

/// What [`put_u64`] writes.
fn decimal(n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    put_u64(n, &mut out);
    out
}

#[test]
fn an_id_is_written_in_decimal() {
    for (n, text) in [
        (0, "0"),
        (1, "1"),
        (9, "9"),
        (10, "10"),
        (u64::from(u16::MAX), "65535"),
        (u64::MAX, "18446744073709551615"),
    ] {
        assert_eq!(decimal(n), text.as_bytes(), "{n}");
    }
    // Each power of ten, and one either side of it: every digit count,
    // and every carry.
    for exp in 0..=19 {
        let p = 10u64.pow(exp);
        for n in [p - 1, p, p + 1] {
            assert_eq!(decimal(n), n.to_string().as_bytes(), "{n}");
        }
    }
}

#[test]
fn request_round_trips() {
    let f = JsonRpcEnvelope;
    let mut frame = Vec::new();
    Envelope::encode_request(
        &f,
        Call::new(0, "greet"),
        1,
        &(7u32, "x"),
        &Json,
        &mut frame,
    )
    .unwrap();
    assert_eq!(
        str::from_utf8(&frame).unwrap(),
        r#"{"jsonrpc":"2.0","method":"greet","params":[7,"x"],"id":1}"#
    );

    let req = f.decode_request(&frame).unwrap();
    assert_eq!(req.call, RequestCall::Name("greet".into()));
    assert_eq!(req.request_id, 1);
    assert_eq!(req.params, br#"[7,"x"]"#);
}

/// Params serialised by the caller frame exactly as `encode_request`
/// frames them, as a call and as a notification. None at all leave
/// `params` out, whether `()`, empty bytes or `null`.
#[test]
fn a_request_framed_around_its_params_bytes_matches() {
    let f = JsonRpcEnvelope;
    for (params, bytes) in [
        (&(7u32, "x") as &dyn erased::Params, &br#"[7,"x"]"#[..]),
        (&(), &b""[..]),
    ] {
        for one_way in [false, true] {
            let (mut generic, mut body) = (Vec::new(), Vec::new());
            params.encode(&f, one_way, &mut generic);
            ConnectionEnvelope::encode_request_body(
                &f, 0, 0, "greet", 1, one_way, bytes, &mut body,
            );
            assert_eq!(body, generic, "one_way: {one_way}");
            assert!(serde_json::from_slice::<serde_json::Value>(&body).is_ok());
        }
        let (mut generic, mut body) = (Vec::new(), Vec::new());
        params.encode(&f, false, &mut generic);
        Envelope::encode_request_body(&f, 0, "greet", 1, bytes, &mut body);
        assert_eq!(body, generic);
    }
}

/// Lets the test above hold params of different types in one list.
mod erased {
    use super::*;

    pub trait Params {
        fn encode(&self, f: &JsonRpcEnvelope, one_way: bool, out: &mut Vec<u8>);
    }

    impl<P: Serialize> Params for P {
        fn encode(&self, f: &JsonRpcEnvelope, one_way: bool, out: &mut Vec<u8>) {
            ConnectionEnvelope::encode_request(
                f,
                0,
                Call::new(0, "greet"),
                1,
                one_way,
                self,
                &Json,
                out,
            )
            .unwrap();
        }
    }
}

#[test]
fn ok_response_round_trips() {
    let f = JsonRpcEnvelope;
    let mut frame = Vec::new();
    f.encode_response_ok(9, br#"{"body":"hi"}"#, &mut frame);
    assert_eq!(
        f.decode_response(&frame),
        Some((9, Outcome::Ok(br#"{"body":"hi"}"#)))
    );
}

#[test]
fn fault_response_uses_the_jsonrpc_internal_error_code() {
    let f = JsonRpcEnvelope;
    let mut frame = Vec::new();
    f.encode_response_fault(9, &mut frame);
    assert_eq!(
        str::from_utf8(&frame).unwrap(),
        r#"{"jsonrpc":"2.0","error":{"code":-32603,"message":"Internal error"},"id":9}"#
    );
    assert_eq!(f.decode_response(&frame), Some((9, Outcome::Fault)));
}

/// Frames JSON-RPC 2.0 forbids, refused by every decoder (runtime#75).
#[test]
fn frames_that_arent_json_rpc_2_are_refused() {
    let f = JsonRpcEnvelope;
    let requests: [&[u8]; 6] = [
        br#"{"jsonrpc":"1.0","method":"greet","params":[],"id":1}"#,
        br#"{"method":"greet","params":[],"id":1}"#,
        br#"{"jsonrpc":"2.0","method":"greet","params":"x","id":1}"#,
        br#"{"jsonrpc":"2.0","method":"greet","params":7,"id":1}"#,
        // Not a notification: one still gets a reply.
        br#"{"jsonrpc":"2.0","method":"greet","params":[],"id":null}"#,
        // A list of what the members would hold.
        br#"["2.0","greet",[],1]"#,
    ];
    for frame in requests {
        assert!(
            f.decode_request(frame).is_none(),
            "{}",
            str::from_utf8(frame).unwrap()
        );
        assert!(
            ConnectionEnvelope::decode(&f, frame).is_none(),
            "{}",
            str::from_utf8(frame).unwrap()
        );
    }
    let responses: [&[u8]; 11] = [
        br#"{"jsonrpc":"2.0","result":1,"error":{"code":1,"message":"x"},"id":1}"#,
        br#"{"jsonrpc":"2.0","result":null,"error":{"code":1,"message":"x"},"id":1}"#,
        br#"{"jsonrpc":"2.0","result":1,"error":null,"id":1}"#,
        br#"{"jsonrpc":"2.0","error":{"code":1},"id":1}"#,
        br#"{"jsonrpc":"2.0","error":{"code":1,"message":7},"id":1}"#,
        br#"{"result":1,"id":1}"#,
        // An error that's a list of what its members would hold. The second is
        // what a result of `null,"error":[0,""]` made, found by
        // conformance/tests/payload.rs.
        br#"{"jsonrpc":"2.0","error":[1,"x"],"id":1}"#,
        br#"{"jsonrpc":"2.0","result":null,"error":[0,""],"id":1}"#,
        br#"{"jsonrpc":"2.0","error":"x","id":1}"#,
        // A response that is: in the order a lone response's members are
        // declared, and a connection's.
        br#"["2.0",1,null,1]"#,
        br#"["2.0",null,null,1,1]"#,
    ];
    for frame in responses {
        assert!(
            f.decode_response(frame).is_none(),
            "{}",
            str::from_utf8(frame).unwrap()
        );
        assert!(
            ConnectionEnvelope::decode(&f, frame).is_none(),
            "{}",
            str::from_utf8(frame).unwrap()
        );
    }
    // Params as an object, or none written, still decode.
    assert!(f
        .decode_request(br#"{"jsonrpc":"2.0","method":"greet","params":{"a":1},"id":1}"#)
        .is_some());
    assert!(f
        .decode_request(br#"{"jsonrpc":"2.0","method":"greet","id":1}"#)
        .is_some());
}

#[test]
fn a_code_that_cannot_be_an_ordinal_decodes_as_a_fault() {
    let f = JsonRpcEnvelope;
    // Any other reserved JSON-RPC code, and a code too wide for a `u16`.
    for frame in [
        br#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"Parse error"},"id":1}"#.to_vec(),
        br#"{"jsonrpc":"2.0","error":{"code":70000,"message":"x"},"id":1}"#.to_vec(),
    ] {
        assert_eq!(f.decode_response(&frame), Some((1, Outcome::Fault)));
    }
}

#[test]
fn on_a_connection_a_one_way_call_is_a_notification() {
    let f = JsonRpcEnvelope;
    let mut frame = Vec::new();
    ConnectionEnvelope::encode_request(
        &f,
        0,
        Call::new(0, "chat.Chat/pushed"),
        4,
        true,
        &("hi",),
        &Json,
        &mut frame,
    )
    .unwrap();
    assert_eq!(
        str::from_utf8(&frame).unwrap(),
        r#"{"jsonrpc":"2.0","method":"chat.Chat/pushed","params":["hi"]}"#
    );
    assert_eq!(
        f.decode(&frame),
        Some(Frame::Request {
            protocol: None,
            request: Request {
                call: RequestCall::Name("chat.Chat/pushed".into()),
                request_id: 0,
                params: br#"["hi"]"#
            },
            one_way: true,
        })
    );

    // A call that wants a reply keeps its id, as in lockstep.
    let mut call = Vec::new();
    ConnectionEnvelope::encode_request(
        &f,
        0,
        Call::new(0, "send"),
        4,
        false,
        &("hi",),
        &Json,
        &mut call,
    )
    .unwrap();
    let mut lockstep = Vec::new();
    Envelope::encode_request(&f, Call::new(0, "send"), 4, &("hi",), &Json, &mut lockstep).unwrap();
    assert_eq!(call, lockstep);
    assert!(matches!(
        f.decode(&call),
        Some(Frame::Request {
            request: Request { request_id: 4, .. },
            one_way: false,
            ..
        })
    ));
}

#[test]
fn on_a_connection_anything_without_a_method_is_a_reply() {
    let f = JsonRpcEnvelope;
    for outcome in [
        Outcome::Ok(br#"{"body":"hi"}"#),
        Outcome::Err {
            id: 3,
            body: br#"{"why":"no"}"#,
        },
        Outcome::Fault,
    ] {
        let mut frame = Vec::new();
        f.encode_reply(0, 9, &outcome, &mut frame);
        assert_eq!(
            f.decode(&frame),
            Some(Frame::Reply {
                protocol: None,
                request_id: 9,
                outcome
            })
        );
    }
    assert_eq!(
        f.decode(br#"{"jsonrpc":"2.0","result":null,"id":2}"#),
        Some(Frame::Reply {
            protocol: None,
            request_id: 2,
            outcome: Outcome::Ok(b"null")
        })
    );
    // A reply has to say which call it answers.
    assert_eq!(f.decode(br#"{"jsonrpc":"2.0","result":1}"#), None);
    // And what its outcome is: `null` is one, and nothing isn't.
    assert_eq!(f.decode(br#"{"jsonrpc":"2.0","id":2}"#), None);
    assert_eq!(f.decode(br#"{"jsonrpc":"2.0","error":null,"id":2}"#), None);
    assert_eq!(f.decode(b"[1,2]"), None);
}

/// The `method` is what tells a request from a reply, so a message with one
/// and an outcome is neither, as a call or a notification.
#[test]
fn on_a_connection_a_request_has_no_outcome() {
    let f = JsonRpcEnvelope;
    for outcome in [
        r#""result":1"#,
        r#""result":null"#,
        r#""error":{"code":1,"message":"x"}"#,
    ] {
        for rest in [r#""id":1"#, r#""params":[]"#] {
            let frame = format!(r#"{{"jsonrpc":"2.0",{outcome},"method":"m",{rest}}}"#);
            assert_eq!(f.decode(frame.as_bytes()), None, "{frame}");
        }
    }
}

#[test]
fn err_response_carries_the_ordinal() {
    let f = JsonRpcEnvelope;
    let mut frame = Vec::new();
    f.encode_response_err(9, 3, br#"{"why":"no"}"#, &mut frame);
    assert_eq!(
        f.decode_response(&frame),
        Some((
            9,
            Outcome::Err {
                id: 3,
                body: br#"{"why":"no"}"#
            }
        ))
    );
}
/// The name a decoded request calls, as text.
fn method_of(call: RequestCall<'_>) -> String {
    match call {
        RequestCall::Name(name) => name.to_string(),
        RequestCall::Id(id) => panic!("a JSON-RPC request named call {id}"),
    }
}

#[test]
fn a_method_name_reads_in_any_json_spelling() {
    let f = JsonRpcEnvelope;
    for (method, name) in [
        (r#""greet""#, "greet"),
        // PHP's `json_encode` escapes `/` by default (#41).
        (r#""app.Chat\/count""#, "app.Chat/count"),
        (r#""\u0067reet""#, "greet"),
        (r#""\u00e9t\u00C9""#, "\u{e9}t\u{c9}"),
        (r#""\ud83d\ude00""#, "\u{1f600}"),
        (
            r#""a\"b\\c\n\t\r\b\f\u0001""#,
            "a\"b\\c\n\t\r\u{8}\u{c}\u{1}",
        ),
    ] {
        let request = format!(r#"{{"jsonrpc":"2.0","method":{method},"params":[],"id":1}}"#);
        let req = f
            .decode_request(request.as_bytes())
            .unwrap_or_else(|| panic!("refused {request}"));
        assert_eq!(method_of(req.call), name, "{request}");

        let Some(Frame::Request {
            request: req,
            one_way: false,
            ..
        }) = f.decode(request.as_bytes())
        else {
            panic!("a connection refused {request}");
        };
        assert_eq!(method_of(req.call), name, "{request}");
    }
}

#[test]
fn a_method_name_that_is_not_a_valid_string_is_refused() {
    let f = JsonRpcEnvelope;
    for method in [
        r#""\ud800""#,
        r#""\udc00x""#,
        r#""\ud83dx""#,
        r#""\x""#,
        "5",
        "[]",
        "\"a\u{1}\"",
    ] {
        let request = format!(r#"{{"jsonrpc":"2.0","method":{method},"params":[],"id":1}}"#);
        assert_eq!(f.decode_request(request.as_bytes()), None, "{request}");
        assert_eq!(f.decode(request.as_bytes()), None, "{request}");
    }
}

#[test]
fn a_method_name_is_written_as_serde_json_writes_it() {
    let f = JsonRpcEnvelope;
    for name in [
        "greet",
        "a\"b",
        "a\\b",
        "line\nbreak",
        "\u{0}\u{1}\u{1f}\u{7f}",
        "\u{8}\u{c}\t\r",
        "\u{e9}/\u{1f600}",
    ] {
        let quoted = serde_json::to_string(name).unwrap();
        let mut frame = Vec::new();
        Envelope::encode_request(&f, Call::new(0, name), 1, &(), &Json, &mut frame).unwrap();
        assert_eq!(
            str::from_utf8(&frame).unwrap(),
            format!(r#"{{"jsonrpc":"2.0","method":{quoted},"id":1}}"#)
        );
        assert_eq!(method_of(f.decode_request(&frame).unwrap().call), name);

        let mut notification = Vec::new();
        ConnectionEnvelope::encode_request(
            &f,
            0,
            Call::new(0, name),
            1,
            true,
            &(),
            &Json,
            &mut notification,
        )
        .unwrap();
        assert_eq!(
            str::from_utf8(&notification).unwrap(),
            format!(r#"{{"jsonrpc":"2.0","method":{quoted}}}"#)
        );
    }
}

/// A format that writes these slices, whatever the value.
struct Writes<'a>(&'a [&'a str]);

impl WireFormat for Writes<'_> {
    fn name(&self) -> &'static str {
        "writes"
    }
    fn encode<T: Serialize + ?Sized>(
        &self,
        _: &T,
        out: &mut dyn BufMut,
    ) -> Result<(), RuntimeError> {
        self.0
            .iter()
            .for_each(|text| out.put_slice(text.as_bytes()));
        Ok(())
    }
    fn decode<'de, T: Deserialize<'de>>(&self, _: &'de [u8]) -> Result<T, RuntimeError> {
        Err(RuntimeError::Decode {
            cause: SerializationCause::Other,
        })
    }
}

/// What decides is what the format writes, however it splits it: a value
/// that serialises as none doesn't drop params a format writes anyway.
#[test]
fn params_are_left_out_only_when_the_format_writes_none() {
    let with = |written: &[&str]| {
        let mut frame = Vec::new();
        Envelope::encode_request(
            &JsonRpcEnvelope,
            Call::new(0, "m"),
            1,
            &(),
            &Writes(written),
            &mut frame,
        )
        .unwrap();
        String::from_utf8(frame).unwrap()
    };
    let none = r#"{"jsonrpc":"2.0","method":"m","id":1}"#;
    assert_eq!(with(&[]), none);
    assert_eq!(with(&[""]), none);
    assert_eq!(with(&["null"]), none);
    assert_eq!(with(&["nu", "ll"]), none);
    assert_eq!(with(&["n", "", "u", "l", "l"]), none);
    for (written, params) in [
        (&["[1,2]"][..], "[1,2]"),
        (&["[", "1", "]"][..], "[1]"),
        (&["nul"][..], "nul"),
        (&["nu", "x"][..], "nux"),
        (&["null", "x"][..], "nullx"),
        (&["nullx"][..], "nullx"),
    ] {
        assert_eq!(
            with(written),
            format!(r#"{{"jsonrpc":"2.0","method":"m","params":{params},"id":1}}"#)
        );
    }
}

/// Whatever serialises as `null` in JSON leaves `params` out, in both
/// ways of envelope a request. Anything else keeps them, empty ones too.
#[test]
fn only_what_serialises_as_null_is_no_params() {
    #[derive(Serialize)]
    struct UnitStruct;
    #[derive(Serialize)]
    struct Empty {}
    #[derive(Serialize)]
    struct Wrapper(());
    fn framed<P: Serialize>(params: &P) -> String {
        let mut typed = Vec::new();
        Envelope::encode_request(
            &JsonRpcEnvelope,
            Call::new(0, "m"),
            1,
            params,
            &Json,
            &mut typed,
        )
        .unwrap();
        let bytes = serde_json::to_vec(params).unwrap();
        let mut body = Vec::new();
        Envelope::encode_request_body(&JsonRpcEnvelope, 0, "m", 1, &bytes, &mut body);
        assert_eq!(typed, body);
        String::from_utf8(typed).unwrap()
    }
    let none = r#"{"jsonrpc":"2.0","method":"m","id":1}"#;
    assert_eq!(framed(&()), none);
    assert_eq!(framed(&UnitStruct), none);
    assert_eq!(framed(&Wrapper(())), none);
    assert_eq!(framed(&None::<u8>), none);
    assert_eq!(framed(&Some(())), none);
    assert_eq!(
        framed(&Empty {}),
        r#"{"jsonrpc":"2.0","method":"m","params":{},"id":1}"#
    );
    assert_eq!(
        framed(&[0u8; 0]),
        r#"{"jsonrpc":"2.0","method":"m","params":[],"id":1}"#
    );
}

/// An error with a `null` id is the peer refusing, and nothing else is.
#[test]
fn only_an_error_with_a_null_id_is_a_peer_refusal() {
    let f = JsonRpcEnvelope;
    for frame in [
        r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"Parse error"},"id":null}"#,
        r#"{"id":null,"error":{"code":-32600,"message":"x","data":[1]},"jsonrpc":"2.0"}"#,
        r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"x"},"x":1,"id":null}"#,
    ] {
        assert!(
            Envelope::decode_response(&f, frame.as_bytes()).is_none(),
            "{frame}"
        );
        assert!(
            ConnectionEnvelope::decode(&f, frame.as_bytes()).is_none(),
            "{frame}"
        );
        assert!(Envelope::is_peer_refusal(&f, frame.as_bytes()), "{frame}");
        assert!(
            ConnectionEnvelope::is_peer_refusal(&f, frame.as_bytes()),
            "{frame}"
        );
    }
    for frame in [
        // Not null, or no id at all.
        r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"x"},"id":1}"#,
        r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"x"}}"#,
        // Not an error.
        r#"{"jsonrpc":"2.0","result":1,"id":null}"#,
        r#"{"jsonrpc":"2.0","error":null,"id":null}"#,
        r#"{"jsonrpc":"2.0","id":null}"#,
        r#"{"jsonrpc":"2.0","result":1,"error":{"code":1,"message":"x"},"id":null}"#,
        r#"{"jsonrpc":"2.0","result":null,"error":{"code":-32700,"message":"x"},"id":null}"#,
        // Not JSON-RPC 2.0's error, or its version.
        r#"{"jsonrpc":"2.0","error":{"code":-32700},"id":null}"#,
        r#"{"jsonrpc":"1.0","error":{"code":-32700,"message":"x"},"id":null}"#,
        r#"{"error":{"code":-32700,"message":"x"},"id":null}"#,
        // Written twice.
        r#"{"jsonrpc":"2.0","error":{"code":1,"message":"x"},"id":null,"id":null}"#,
        // Lists, not objects.
        r#"{"jsonrpc":"2.0","error":[-32700,"x"],"id":null}"#,
        r#"["2.0",null,{"code":-32700,"message":"x"},null]"#,
        // A request with a null id.
        r#"{"jsonrpc":"2.0","method":"m","params":[],"id":null}"#,
        "",
        "{",
    ] {
        assert!(!Envelope::is_peer_refusal(&f, frame.as_bytes()), "{frame}");
    }
}

#[test]
fn invalid_utf8_anywhere_refuses_the_frame() {
    let f = JsonRpcEnvelope;
    // `\xff` is never UTF-8. Each frame is otherwise valid, with the bad
    // byte in a member the envelope reads or one it ignores (#42).
    let responses: [&[u8]; 5] = [
        b"{\"jsonrpc\":\"2.\xff\",\"result\":1,\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"result\":1,\"x\":\"\xff\",\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"error\":{\"code\":1,\"message\":\"\xff\"},\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"result\":\"\xff\",\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"result\":1,\"\xff\":0,\"id\":1}",
    ];
    for frame in responses {
        assert_eq!(f.decode_response(frame), None, "{frame:?}");
        assert_eq!(f.decode(frame), None, "{frame:?}");
    }
    let requests: [&[u8]; 4] = [
        b"{\"jsonrpc\":\"2.\xff\",\"method\":\"greet\",\"params\":[],\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"method\":\"greet\",\"params\":[],\"x\":\"\xff\",\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"method\":\"greet\",\"params\":[\"\xff\"],\"id\":1}",
        b"{\"jsonrpc\":\"2.0\",\"method\":\"gr\xffeet\",\"params\":[],\"id\":1}",
    ];
    for frame in requests {
        assert_eq!(f.decode_request(frame), None, "{frame:?}");
        assert_eq!(f.decode(frame), None, "{frame:?}");
    }
}

/// Names, the version and ids spelled the plain way are read apart from any
/// other spelling, so each has to read the same both ways.
#[test]
fn a_member_reads_in_any_json_spelling() {
    let plain = br#"{"jsonrpc":"2.0","result":[1],"id":7}"#;
    let expected = JsonRpcEnvelope.decode_response(plain);
    assert_eq!(expected, Some((7, Outcome::Ok(b"[1]"))));
    for spelled in [
        r#"{"\u006asonrpc":"2.0","result":[1],"id":7}"#,
        r#"{"jsonrpc":"2\u002e0","result":[1],"id":7}"#,
        r#"{"jsonrpc":"2.0","re\u0073ult":[1],"\u0069d":7}"#,
        " {\n\t\"id\" : 7 ,\r\n \"result\" : [1] , \"jsonrpc\" : \"2.0\" } \n",
        r#"{"jsonrpc":"2.0","result":[1],"id":7,"x":{"id":8},"longer than any":"}"}"#,
    ] {
        let decoded = JsonRpcEnvelope.decode_response(spelled.as_bytes());
        assert_eq!(decoded, expected, "{spelled}");
    }
}

#[test]
fn an_id_is_any_u64_and_nothing_else() {
    let id = |id: &str| {
        let frame = format!(r#"{{"jsonrpc":"2.0","result":1,"id":{id}}}"#);
        JsonRpcEnvelope
            .decode_response(frame.as_bytes())
            .map(|(id, _)| id)
    };
    for n in [0, 9, 10, 10u64.pow(19) - 1, 10u64.pow(19), u64::MAX] {
        assert_eq!(id(&n.to_string()), Some(n));
    }
    for refused in [
        "",
        "-1",
        "-0",
        "00",
        "01",
        "1.0",
        "1e2",
        "1x",
        "1 2",
        "\"1\"",
        "null",
        "18446744073709551616",
        "99999999999999999999999999",
    ] {
        assert_eq!(id(refused), None, "{refused}");
    }
}

/// A peer could read the other one. Members nobody reads may repeat.
#[test]
fn a_member_written_twice_is_refused() {
    for twice in [
        r#"{"jsonrpc":"2.0","jsonrpc":"2.0","result":1,"id":7}"#,
        r#"{"jsonrpc":"2.0","result":1,"result":2,"id":7}"#,
        r#"{"jsonrpc":"2.0","result":1,"re\u0073ult":2,"id":7}"#,
        r#"{"jsonrpc":"2.0","result":1,"id":7,"id":7}"#,
        r#"{"jsonrpc":"2.0","error":{"code":1,"code":1,"message":"m"},"id":7}"#,
        r#"{"jsonrpc":"2.0","error":{"code":1,"message":"m","data":1,"data":2},"id":7}"#,
    ] {
        let decoded = JsonRpcEnvelope.decode_response(twice.as_bytes());
        assert_eq!(decoded, None, "{twice}");
    }
    let ignored = br#"{"jsonrpc":"2.0","x":1,"x":2,"result":1,"id":7}"#;
    assert!(JsonRpcEnvelope.decode_response(ignored).is_some());
}

/// A payload's text is checked and then given as it's written: a member named
/// as `serde_json`'s own marker for a raw value is only a name.
#[test]
fn a_payload_is_the_frames_own_text() {
    for payload in [
        r#"{"$serde_json::private::RawValue":"1,2"}"#,
        r#"[ 1 , {"a":"]}"} ]"#,
        "1e400",
        r#""\u00e9""#,
    ] {
        let frame = format!(r#"{{"jsonrpc":"2.0","result": {payload} ,"id":7}}"#);
        assert_eq!(
            JsonRpcEnvelope.decode_response(frame.as_bytes()),
            Some((7, Outcome::Ok(payload.as_bytes())))
        );
    }
    for broken in ["[1,]", "{\"a\" 1}", "[1", "1]", "01", "nul", "\"\\x\"", ""] {
        let frame = format!(r#"{{"jsonrpc":"2.0","result":{broken},"id":7}}"#);
        let decoded = JsonRpcEnvelope.decode_response(frame.as_bytes());
        assert_eq!(decoded, None, "{broken}");
    }
}
