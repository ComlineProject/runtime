use core::marker::PhantomData;
use std::io::{self, Write};

use serde::de::DeserializeSeed;
use serde::{Deserialize, Serialize};

use super::shape::{Shaped, StructShape};
use super::BufWriter;
use crate::contract::{BufMut, RuntimeError, SerializationCause, WireFormat};

/// [`WireFormat`] over JSON (`serde_json`). Verbose next to MessagePack, but
/// the pairing for [`JsonRpcEnvelope`](crate::envelope::JsonRpcEnvelope) and handy
/// for debugging on the wire.
#[derive(Debug, Default, Clone, Copy)]
pub struct Json;

impl WireFormat for Json {
    fn name(&self) -> &'static str {
        crate::contract::FORMAT_JSON
    }

    fn encode<T: Serialize + ?Sized>(
        &self,
        value: &T,
        out: &mut dyn BufMut,
    ) -> Result<(), RuntimeError> {
        let mut serializer = serde_json::Serializer::with_formatter(BufWriter(out), Compact);
        value
            .serialize(&mut serializer)
            .map_err(|e| error_of(&e, |cause| RuntimeError::Encode { cause }))
    }

    fn decode<'de, T: Deserialize<'de>>(&self, bytes: &'de [u8]) -> Result<T, RuntimeError> {
        self.decode_seed(PhantomData::<T>, bytes)
    }
}

/// `serde_json`'s compact form, writing a byte array in chunks: the same text,
/// `[1,2,255]`, without three writes per item.
struct Compact;

impl serde_json::ser::Formatter for Compact {
    fn write_byte_array<W: ?Sized + Write>(&mut self, w: &mut W, value: &[u8]) -> io::Result<()> {
        const CHUNK: usize = 128;

        w.write_all(b"[")?;
        // At most three digits and a comma each.
        let mut out = [0; 4 * CHUNK];
        for (nth, chunk) in value.chunks(CHUNK).enumerate() {
            let mut at = 0;
            let mut put = |byte: u8| {
                out[at] = byte;
                at += 1;
            };
            for (i, &item) in chunk.iter().enumerate() {
                if nth + i > 0 {
                    put(b',');
                }
                if item >= 100 {
                    put(b'0' + item / 100);
                }
                if item >= 10 {
                    put(b'0' + item / 10 % 10);
                }
                put(b'0' + item % 10);
            }
            w.write_all(&out[..at])?;
        }
        w.write_all(b"]")
    }
}

impl Json {
    /// [`decode`](WireFormat::decode) through a [`DeserializeSeed`], for a
    /// caller whose type is known only at runtime: a seed that carries the
    /// schema's type can read a value with no Rust type of its own. This is
    /// `serde_json::from_slice` spelled out, so it is just as strict: after
    /// the value only whitespace may follow.
    pub fn decode_seed<'de, S: DeserializeSeed<'de>>(
        &self,
        seed: S,
        bytes: &'de [u8],
    ) -> Result<S::Value, RuntimeError> {
        let mut de = serde_json::Deserializer::from_slice(bytes);
        // A struct only by name (runtime#74).
        let value = seed
            .deserialize(Shaped { de: &mut de, shape: StructShape::Map })
            .map_err(|e| error_of(&e, |cause| RuntimeError::Decode { cause }))?;
        de.end()
            .map_err(|e| error_of(&e, |cause| RuntimeError::Decode { cause }))?;
        Ok(value)
    }
}

/// The [`RuntimeError`] for a `serde_json` error: what its message names,
/// else what its category says.
fn error_of(
    error: &serde_json::Error,
    way: fn(SerializationCause) -> RuntimeError,
) -> RuntimeError {
    use serde_json::error::Category;
    let otherwise = match error.classify() {
        Category::Eof => SerializationCause::Truncated,
        Category::Syntax => SerializationCause::Malformed,
        Category::Data | Category::Io => SerializationCause::Other,
    };
    crate::bounds::error_of(error, way, otherwise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Msg<'a> {
        n: u32,
        #[serde(borrow)]
        s: &'a str,
    }

    #[test]
    fn round_trips_borrowed() {
        let mut buf = Vec::new();
        Json.encode(&Msg { n: 7, s: "hi" }, &mut buf).unwrap();
        assert_eq!(buf, br#"{"n":7,"s":"hi"}"#);

        let back: Msg = Json.decode(&buf).unwrap();
        assert_eq!(back, Msg { n: 7, s: "hi" });
    }

    /// serde_json's default float parser is off by one ulp here; the
    /// `float_roundtrip` feature reads every written `f64` back exactly.
    /// Found by `conformance/tests/properties.rs`.
    #[test]
    fn an_f64_reads_back_exactly() {
        let x = 4.520618856987477e-279_f64;
        let mut buf = Vec::new();
        Json.encode(&x, &mut buf).unwrap();
        assert_eq!(Json.decode::<f64>(&buf).map(f64::to_bits), Ok(x.to_bits()));
    }

    /// `serde`'s own words come through as the cause.
    #[test]
    fn a_failure_says_why() {
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct Named {
            name: u32,
        }
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        enum Two {
            A,
            B,
        }
        let cause = |e: RuntimeError| match e {
            RuntimeError::Decode { cause } => cause,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            cause(Json.decode::<Named>(b"{}").unwrap_err()),
            SerializationCause::Missing
        );
        assert_eq!(
            cause(Json.decode::<Two>(br#""C""#).unwrap_err()),
            SerializationCause::Unknown
        );
        assert_eq!(
            cause(Json.decode::<u32>(br#""a""#).unwrap_err()),
            SerializationCause::Type
        );
        assert_eq!(
            cause(Json.decode::<&str>(b"\"\xff\"").unwrap_err()),
            SerializationCause::Utf8
        );

        let mut out = Vec::new();
        let keyed: std::collections::BTreeMap<(u8, u8), u8> = [((1, 2), 3)].into();
        assert_eq!(
            Json.encode(&keyed, &mut out),
            Err(RuntimeError::Encode {
                cause: SerializationCause::Unsupported
            })
        );
    }

    #[test]
    fn garbage_is_a_serialization_error() {
        let err = Json.decode::<u32>(b"not json").unwrap_err();
        assert_eq!(
            err,
            RuntimeError::Decode {
                cause: SerializationCause::Malformed
            }
        );
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    enum Shape {
        Dot,
        Line(u32),
        Box { w: u16, h: u16 },
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Rich {
        tag: Option<u8>,
        shape: Shape,
        xs: Vec<i32>,
        ip: [u8; 4],
    }

    fn rich_values() -> Vec<Rich> {
        vec![
            Rich {
                tag: None,
                shape: Shape::Dot,
                xs: vec![],
                ip: [127, 0, 0, 1],
            },
            Rich {
                tag: Some(9),
                shape: Shape::Line(70_000),
                xs: vec![-1, 0, 1],
                ip: [10, 0, 0, 2],
            },
            Rich {
                tag: Some(0),
                shape: Shape::Box { w: 3, h: 4 },
                xs: vec![i32::MIN],
                ip: [255; 4],
            },
        ]
    }

    /// The seeded and derived paths decode the same bytes to the same result.
    fn same_both_ways(fmt: &Json, bytes: &[u8]) -> Result<Rich, RuntimeError> {
        let derived = fmt.decode::<Rich>(bytes);
        let seeded = fmt.decode_seed(PhantomData::<Rich>, bytes);
        assert_eq!(
            derived, seeded,
            "decode and decode_seed differ on {bytes:02x?}"
        );
        derived
    }

    /// An integer whose width is chosen at runtime: a seed with no Rust type
    /// of its own for the value it reads.
    struct Width(u8);

    impl<'de> DeserializeSeed<'de> for Width {
        type Value = u64;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<u64, D::Error> {
            match self.0 {
                1 => u8::deserialize(d).map(u64::from),
                2 => u16::deserialize(d).map(u64::from),
                _ => u32::deserialize(d).map(u64::from),
            }
        }
    }

    #[test]
    fn decode_seed_equals_decode() {
        for value in rich_values() {
            let mut buf = Vec::new();
            Json.encode(&value, &mut buf).unwrap();
            assert_eq!(same_both_ways(&Json, &buf), Ok(value));
        }
    }

    #[test]
    fn decode_seed_refuses_what_decode_refuses() {
        let mut buf = Vec::new();
        Json.encode(&rich_values().remove(1), &mut buf).unwrap();

        let garbage: &[u8] = b"not json";
        let truncated = &buf[..buf.len() - 1];
        let mut trailing = buf.clone();
        trailing.extend_from_slice(b" 1");
        for (bad, cause) in [
            (garbage, SerializationCause::Malformed),
            (truncated, SerializationCause::Truncated),
            (&trailing, SerializationCause::TrailingBytes),
        ] {
            assert_eq!(
                same_both_ways(&Json, bad),
                Err(RuntimeError::Decode { cause })
            );
        }

        // As in `serde_json::from_slice`, trailing whitespace is fine.
        let mut spaced = buf.clone();
        spaced.extend_from_slice(b" \n");
        assert_eq!(same_both_ways(&Json, &spaced), Ok(rich_values().remove(1)));
    }

    #[test]
    fn a_seed_decodes_with_the_type_known_at_runtime() {
        assert_eq!(Json.decode_seed(Width(1), b"200"), Ok(200));
        assert_eq!(Json.decode_seed(Width(4), b"300"), Ok(300));
        assert_eq!(
            Json.decode_seed(Width(1), b"300"),
            Err(RuntimeError::Decode {
                cause: SerializationCause::Type
            })
        );
        assert_eq!(
            Json.decode_seed(Width(4), b"300 1"),
            Err(RuntimeError::Decode {
                cause: SerializationCause::TrailingBytes
            })
        );
    }
}
