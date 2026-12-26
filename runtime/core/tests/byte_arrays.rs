//! The byte-array adapters (`bounds::{encode, decode}::{bytes, bytes_max}`,
//! `Bytes`, `BytesSeed`) write what a `Vec<u8>` writes through `serde`, and
//! read what it reads, in every format and at any depth. They only skip the
//! call per item.
#![cfg(feature = "std")]

use std::collections::BTreeMap;
use std::fmt::Debug;

use comline_runtime::bounds::{decode, encode, Bytes, BytesSeed};
use comline_runtime::contract::{RuntimeError, WireFormat};
use comline_runtime::format::{Json, MsgPack, Packed};
use serde::de::{DeserializeOwned, DeserializeSeed};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Every item value; both sides of each length prefix and chunk size.
fn arrays() -> Vec<Vec<u8>> {
    let mut arrays: Vec<Vec<u8>> = [
        0, 1, 2, 15, 16, 17, 127, 128, 129, 255, 256, 257, 300, 511, 512, 513, 65535, 65536,
    ]
    .into_iter()
    .map(|len: usize| (0..len).map(|i| (i * 7) as u8).collect())
    .collect();
    arrays.push((0..=255).collect());
    arrays.push(vec![0; 300]);
    arrays.push(vec![255; 300]);
    arrays
}

mod plain {
    use super::*;

    #[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
    pub struct Whole(pub Vec<u8>);

    #[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
    pub struct Max300(#[serde(with = "max_300")] pub Vec<u8>);

    /// What generated code does for `u8[max 300]` without the new adapters.
    mod max_300 {
        use super::*;

        pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
            encode::vec::<S, u8, 300>(v, s)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
            decode::vec::<D, u8, 300>(d)
        }
    }
}

mod at_once {
    use super::*;

    #[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
    pub struct Whole(
        #[serde(
            deserialize_with = "comline_runtime::bounds::decode::bytes",
            serialize_with = "comline_runtime::bounds::encode::bytes"
        )]
        pub Vec<u8>,
    );

    #[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
    pub struct Max300(
        #[serde(
            deserialize_with = "comline_runtime::bounds::decode::bytes_max::<_, 300>",
            serialize_with = "comline_runtime::bounds::encode::bytes_max::<_, 300>"
        )]
        pub Vec<u8>,
    );
}

/// `B` everywhere a value can be.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Everywhere<B> {
    id: u32,
    field: B,
    option: Option<B>,
    none: Option<B>,
    items: Vec<B>,
    tuple: (u8, B, String),
    newtype: Choice<B>,
    pair: Choice<B>,
    named: Choice<B>,
    unit: Choice<B>,
    map: BTreeMap<String, B>,
    after: i64,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
enum Choice<B> {
    One(B),
    Two(B, u16),
    Named { a: i8, b: B },
    Unit,
}

fn everywhere<B: Clone>(b: B) -> Everywhere<B> {
    Everywhere {
        id: 7,
        field: b.clone(),
        option: Some(b.clone()),
        none: None,
        items: vec![b.clone(), b.clone()],
        tuple: (200, b.clone(), "x".into()),
        newtype: Choice::One(b.clone()),
        pair: Choice::Two(b.clone(), 9),
        named: Choice::Named {
            a: -1,
            b: b.clone(),
        },
        unit: Choice::Unit,
        map: [("k".to_string(), b)].into(),
        after: -70_000,
    }
}

fn encoded<W: WireFormat, T: Serialize + ?Sized>(
    format: &W,
    value: &T,
) -> Result<Vec<u8>, RuntimeError> {
    let mut out = Vec::new();
    let result = format.encode(value, &mut out).map(|()| out);
    assert_eq!(
        format.encoded_len(value),
        result.as_ref().map(Vec::len).map_err(|e| *e)
    );
    result
}

/// `a` and `b` are the same value in two types: the same bytes, or the same
/// refusal.
fn encodes_alike<W: WireFormat, A: Serialize, B: Serialize>(
    format: &W,
    a: &A,
    b: &B,
) -> Result<Vec<u8>, RuntimeError> {
    let bytes = encoded(format, a);
    assert!(bytes == encoded(format, b), "{} differs", format.name());
    bytes
}

/// Both types read `bytes` as the same value, or refuse them for the same
/// reason. Compared by their own `Debug`, less the module.
fn decodes_alike<W: WireFormat, A: DeserializeOwned + Debug, B: DeserializeOwned + Debug>(
    format: &W,
    bytes: &[u8],
) -> bool {
    let a = format.decode::<A>(bytes);
    let b = format.decode::<B>(bytes);
    assert_eq!(
        format!("{a:?}"),
        format!("{b:?}"),
        "{} differs on {:02x?}",
        format.name(),
        &bytes[..bytes.len().min(64)]
    );
    a.is_ok()
}

fn every_format(check: impl Fn(&dyn Fn(Case) -> Outcome)) {
    check(&|case| case.run(&Packed));
    check(&|case| case.run(&MsgPack));
    check(&|case| case.run(&Json));
}

/// `WireFormat` isn't object safe, so a check names what to do with one.
enum Case<'a> {
    Encode(&'a [u8]),
    Decode(&'a [u8]),
}

#[derive(PartialEq, Debug)]
enum Outcome {
    Encoded {
        whole: Vec<u8>,
        max: Result<Vec<u8>, RuntimeError>,
    },
    Decoded {
        whole: bool,
        max: bool,
    },
}

impl Case<'_> {
    fn run<W: WireFormat>(self, format: &W) -> Outcome {
        match self {
            Case::Encode(array) => {
                let v = array.to_vec();
                let whole =
                    encodes_alike(format, &plain::Whole(v.clone()), &at_once::Whole(v.clone()))
                        .unwrap();
                let max = encodes_alike(format, &plain::Max300(v.clone()), &at_once::Max300(v));
                Outcome::Encoded { whole, max }
            }
            Case::Decode(bytes) => Outcome::Decoded {
                whole: decodes_alike::<W, plain::Whole, at_once::Whole>(format, bytes),
                max: decodes_alike::<W, plain::Max300, at_once::Max300>(format, bytes),
            },
        }
    }
}

#[test]
fn the_same_bytes_and_back() {
    every_format(|run| {
        for array in arrays() {
            let Outcome::Encoded { whole, max } = run(Case::Encode(&array)) else {
                unreachable!()
            };
            assert_eq!(max.is_ok(), array.len() <= 300);
            assert_eq!(
                run(Case::Decode(&whole)),
                Outcome::Decoded {
                    whole: true,
                    max: array.len() <= 300
                }
            );
        }
    });
}

#[test]
fn the_same_anywhere_inside_a_value() {
    fn check<W: WireFormat>(format: W) {
        for array in arrays() {
            let a = everywhere(plain::Whole(array.clone()));
            let b = everywhere(at_once::Whole(array.clone()));
            let bytes = encodes_alike(&format, &a, &b).unwrap();
            assert_eq!(format.decode::<Everywhere<plain::Whole>>(&bytes), Ok(a));
            assert_eq!(format.decode::<Everywhere<at_once::Whole>>(&bytes), Ok(b));

            let a = everywhere(plain::Max300(array.clone()));
            let b = everywhere(at_once::Max300(array));
            let _ = encodes_alike(&format, &a, &b);
            decodes_alike::<W, Everywhere<plain::Max300>, Everywhere<at_once::Max300>>(
                &format, &bytes,
            );
        }
    }
    check(Packed);
    check(MsgPack);
    check(Json);
}

/// Cut short, changed or something else entirely: accepted by both or
/// refused by both, for the same reason.
#[test]
fn the_same_input_is_refused() {
    fn check<W: WireFormat>(format: W, others: &[&[u8]]) {
        for bytes in others {
            decodes_alike::<W, plain::Whole, at_once::Whole>(&format, bytes);
            decodes_alike::<W, plain::Max300, at_once::Max300>(&format, bytes);
        }
        for len in [0, 3, 200, 300, 301] {
            let whole = encoded(&format, &(0..len).map(|i| i as u8).collect::<Vec<u8>>()).unwrap();
            for cut in 0..whole.len() {
                decodes_alike::<W, plain::Whole, at_once::Whole>(&format, &whole[..cut]);
                decodes_alike::<W, plain::Max300, at_once::Max300>(&format, &whole[..cut]);
            }
            for at in 0..whole.len().min(40) {
                for byte in 0..=255 {
                    let mut changed = whole.clone();
                    changed[at] = byte;
                    decodes_alike::<W, plain::Whole, at_once::Whole>(&format, &changed);
                    decodes_alike::<W, plain::Max300, at_once::Max300>(&format, &changed);
                }
            }
        }
    }
    let huge = [0xff, 0xff, 0xff, 0xff, 0x0f, 1, 2];
    check(Packed, &[&huge, &[3, 1, 2], &[2, 1, 2, 3]]);
    check(
        MsgPack,
        &[
            &[0xc4, 2, 1, 2],
            &[0xc0],
            &[0xa2, b'h', b'i'],
            &[0xdd, 0xff, 0xff, 0xff, 0xff, 1],
            &[0x92, 0xcd, 0, 1, 2],
            &[0x92, 0xcd, 1, 0, 2],
            &[0x91, 0xff],
            &[0x81, 1, 2],
        ],
    );
    check(
        Json,
        &[
            b"\"hi\"",
            b"null",
            b"[256]",
            b"[-1]",
            b"[1.0]",
            b"[1,]",
            b"[ 1 , 2 ]",
            b"{\"0\":1}",
            b"7",
        ],
    );
}

/// Arrays of integers on the wire, never a string or MessagePack's `bin`.
#[test]
fn an_array_on_the_wire() {
    assert_eq!(
        encoded(&MsgPack, &Bytes(&[1, 200])).unwrap(),
        [0x92, 1, 0xcc, 200]
    );
    assert_eq!(encoded(&Json, &Bytes(&[1, 200])).unwrap(), b"[1,200]");
    assert_eq!(encoded(&Packed, &Bytes(&[1, 200])).unwrap(), [2, 1, 200]);
    assert!(MsgPack
        .decode::<at_once::Whole>(&[0xa2, b'h', b'i'])
        .is_err());
    assert!(Json.decode::<at_once::Whole>(b"\"hi\"").is_err());
}

/// `Bytes` and `BytesSeed`, as generated helpers nest them.
#[test]
fn nested_adapters() {
    struct Chunks<'a>(&'a [Vec<u8>]);

    impl Serialize for Chunks<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(self.0.iter().map(|chunk| Bytes(chunk)))
        }
    }

    #[derive(PartialEq, Debug)]
    struct Read(Vec<Vec<u8>>);

    impl<'de> Deserialize<'de> for Read {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            use comline_runtime::bounds::ItemsSeed;
            ItemsSeed::<_, Vec<Vec<u8>>>::new(BytesSeed::new(3), 2)
                .deserialize(d)
                .map(Read)
        }
    }

    fn check<W: WireFormat>(format: W) {
        let chunks = vec![vec![1, 2, 250], vec![]];
        let bytes = encodes_alike(&format, &chunks, &Chunks(&chunks)).unwrap();
        assert_eq!(format.decode::<Read>(&bytes), Ok(Read(chunks)));
        let over = encoded(&format, &vec![vec![1u8, 2, 3, 4]]).unwrap();
        assert!(matches!(
            format.decode::<Read>(&over),
            Err(RuntimeError::BoundExceeded { .. })
        ));
    }
    check(Packed);
    check(MsgPack);
    check(Json);
}

/// A sequence or map with no length up front, whose items hold byte arrays.
#[test]
fn a_length_known_only_at_the_end() {
    struct Uncounted<T>(Vec<T>);

    impl<T: Serialize> Serialize for Uncounted<T> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(self.0.iter().filter(|_| true))
        }
    }

    struct UncountedMap<T>(Vec<T>);

    impl<T: Serialize> Serialize for UncountedMap<T> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.collect_map(self.0.iter().map(|v| ("k", v)).filter(|_| true))
        }
    }

    for n in [0, 1, 15, 16, 20] {
        let array: Vec<u8> = (100..200).collect();
        let counted = encoded(&MsgPack, &vec![array.clone(); n]).unwrap();
        let uncounted = Uncounted(vec![at_once::Whole(array.clone()); n]);
        assert_eq!(encoded(&MsgPack, &uncounted).unwrap(), counted);
        // One header of the same size either way: 80 | n for 90 | n, or
        // de for dc.
        let map = encoded(&MsgPack, &UncountedMap(vec![at_once::Whole(array); n])).unwrap();
        let header = if n < 16 {
            vec![0x80 | n as u8]
        } else {
            vec![0xde, 0, n as u8]
        };
        assert!(map.starts_with(&header));
        assert_eq!(map.len(), counted.len() + 2 * n);
    }
}
