//! The `msgpack@1` serializer: `rmp-serde`'s, except that `serialize_bytes`
//! writes an array.
//!
//! `msgpack@1` has one form for a `u8[]`, an array of integers, and never
//! `bin`. A byte array handed over whole
//! ([`bounds::encode::bytes`](crate::bounds::encode::bytes)) is therefore
//! written as that array, in chunks: the same bytes a `Vec<u8>` gives through
//! `serde`, without a call per item. `rmp-serde` has no setting for that, and
//! its compound serializers hand its own serializer to every value inside, so
//! the compounds here are this module's.

use std::io::Write;
use std::vec::Vec;

use rmp::encode::{write_array_len, write_map_len, ValueWriteError};
use rmp_serde::encode::Error;
use rmp_serde::MSGPACK_EXT_STRUCT_NAME;
use serde::ser::{self, Error as _, Serialize};

/// How many items of a byte array are encoded before they are handed to the
/// writer.
const CHUNK: usize = 256;

/// Goes with every value it writes, however deep.
pub(super) struct Serializer<'a, W: Write>(pub &'a mut rmp_serde::Serializer<W>);

/// What a header announces.
#[derive(Clone, Copy)]
enum Kind {
    Array,
    Map,
}

/// Writes the header of an array of `len` items or a map of `len` entries.
fn header<W: Write>(w: &mut W, kind: Kind, len: usize) -> Result<(), Error> {
    let len =
        u32::try_from(len).map_err(|_| Error::custom("a length above what MessagePack holds"))?;
    match kind {
        Kind::Array => write_array_len(w, len)?,
        Kind::Map => write_map_len(w, len)?,
    };
    Ok(())
}

impl<'a, W: Write> Serializer<'a, W> {
    fn array(self, len: usize) -> Result<Compound<'a, W>, Error> {
        header(self.0.get_mut(), Kind::Array, len)?;
        Ok(Compound(self.0))
    }

    /// The start of an enum's variant with data: a map of one entry, whose
    /// value is next.
    fn variant(self, variant: &'static str) -> Result<Self, Error> {
        header(self.0.get_mut(), Kind::Map, 1)?;
        ser::Serializer::serialize_str(&mut *self.0, variant)?;
        Ok(self)
    }

    fn items(self, kind: Kind, len: Option<usize>) -> Result<Items<'a, W>, Error> {
        let uncounted = match len {
            Some(len) => {
                header(self.0.get_mut(), kind, len)?;
                None
            }
            None => Some(Uncounted {
                kind,
                len: 0,
                ser: rmp_serde::Serializer::new(Vec::new()),
            }),
        };
        Ok(Items {
            ser: self.0,
            uncounted,
        })
    }
}

/// The methods `rmp-serde` answers for as it is.
macro_rules! forward {
    ($($method:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {$(
        #[inline]
        fn $method(self, $($arg: $ty),*) -> Result<(), Error> {
            ser::Serializer::$method(&mut *self.0, $($arg),*)
        }
    )*};
}

impl<'a, W: Write> ser::Serializer for Serializer<'a, W> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Items<'a, W>;
    type SerializeTuple = Compound<'a, W>;
    type SerializeTupleStruct = Compound<'a, W>;
    type SerializeTupleVariant = Compound<'a, W>;
    type SerializeMap = Items<'a, W>;
    type SerializeStruct = Compound<'a, W>;
    type SerializeStructVariant = Compound<'a, W>;

    forward!(
        serialize_bool(v: bool),
        serialize_i8(v: i8),
        serialize_i16(v: i16),
        serialize_i32(v: i32),
        serialize_i64(v: i64),
        serialize_i128(v: i128),
        serialize_u8(v: u8),
        serialize_u16(v: u16),
        serialize_u32(v: u32),
        serialize_u64(v: u64),
        serialize_u128(v: u128),
        serialize_f32(v: f32),
        serialize_f64(v: f64),
        serialize_char(v: char),
        serialize_str(v: &str),
        serialize_none(),
        serialize_unit(),
        serialize_unit_struct(name: &'static str),
        serialize_unit_variant(name: &'static str, index: u32, variant: &'static str),
    );

    /// An array of integers: one byte below 128, `cc` and the byte from there.
    fn serialize_bytes(self, v: &[u8]) -> Result<(), Error> {
        let w = self.0.get_mut();
        header(w, Kind::Array, v.len())?;
        let mut out = [0; 2 * CHUNK];
        for chunk in v.chunks(CHUNK) {
            let mut at = 0;
            for &byte in chunk {
                // The marker is overwritten when the byte needs none.
                out[at] = 0xcc;
                at += usize::from(byte >> 7);
                out[at] = byte;
                at += 1;
            }
            w.write_all(&out[..at])
                .map_err(ValueWriteError::InvalidDataWrite)?;
        }
        Ok(())
    }

    #[inline]
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Error> {
        value.serialize(self)
    }

    #[inline]
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        if name == MSGPACK_EXT_STRUCT_NAME {
            return ser::Serializer::serialize_newtype_struct(&mut *self.0, name, value);
        }
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        value.serialize(self.variant(variant)?)
    }

    #[inline]
    fn serialize_seq(self, len: Option<usize>) -> Result<Items<'a, W>, Error> {
        self.items(Kind::Array, len)
    }

    #[inline]
    fn serialize_map(self, len: Option<usize>) -> Result<Items<'a, W>, Error> {
        self.items(Kind::Map, len)
    }

    #[inline]
    fn serialize_tuple(self, len: usize) -> Result<Compound<'a, W>, Error> {
        self.array(len)
    }

    #[inline]
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Compound<'a, W>, Error> {
        self.array(len)
    }

    /// By position, like every struct.
    #[inline]
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Compound<'a, W>, Error> {
        self.array(len)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Compound<'a, W>, Error> {
        self.variant(variant)?.array(len)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Compound<'a, W>, Error> {
        self.variant(variant)?.array(len)
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

/// What has a fixed number of values: they follow the header, one after
/// another.
pub(super) struct Compound<'a, W: Write>(&'a mut rmp_serde::Serializer<W>);

impl<W: Write> Compound<'_, W> {
    #[inline]
    fn value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        value.serialize(Serializer(&mut *self.0))
    }
}

macro_rules! compound {
    ($($trait:ident::$method:ident($($key:ident: $ty:ty)?)),* $(,)?) => {$(
        impl<W: Write> ser::$trait for Compound<'_, W> {
            type Ok = ();
            type Error = Error;

            #[inline]
            fn $method<T: Serialize + ?Sized>(&mut self, $($key: $ty,)? value: &T) -> Result<(), Error> {
                self.value(value)
            }

            #[inline]
            fn end(self) -> Result<(), Error> {
                Ok(())
            }
        }
    )*};
}

compound!(
    SerializeTuple::serialize_element(),
    SerializeTupleStruct::serialize_field(),
    SerializeTupleVariant::serialize_field(),
    SerializeStruct::serialize_field(_key: &'static str),
    SerializeStructVariant::serialize_field(_key: &'static str),
);

/// A sequence's items or a map's keys and values.
pub(super) struct Items<'a, W: Write> {
    ser: &'a mut rmp_serde::Serializer<W>,
    uncounted: Option<Uncounted>,
}

/// Values whose number isn't known before the last, kept until it is, since
/// it goes first.
struct Uncounted {
    kind: Kind,
    /// Items or entries so far.
    len: usize,
    ser: rmp_serde::Serializer<Vec<u8>>,
}

impl<W: Write> Items<'_, W> {
    /// Writes one value; `counts` unless it is the second half of an entry.
    #[inline]
    fn value<T: Serialize + ?Sized>(&mut self, value: &T, counts: bool) -> Result<(), Error> {
        match &mut self.uncounted {
            None => value.serialize(Serializer(&mut *self.ser)),
            Some(uncounted) => {
                uncounted.len += usize::from(counts);
                value.serialize(Serializer(&mut uncounted.ser))
            }
        }
    }

    #[inline]
    fn finish(self) -> Result<(), Error> {
        if let Some(uncounted) = self.uncounted {
            let w = self.ser.get_mut();
            header(w, uncounted.kind, uncounted.len)?;
            w.write_all(uncounted.ser.get_ref())
                .map_err(ValueWriteError::InvalidDataWrite)?;
        }
        Ok(())
    }
}

impl<W: Write> ser::SerializeSeq for Items<'_, W> {
    type Ok = ();
    type Error = Error;

    #[inline]
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.value(value, true)
    }

    #[inline]
    fn end(self) -> Result<(), Error> {
        self.finish()
    }
}

impl<W: Write> ser::SerializeMap for Items<'_, W> {
    type Ok = ();
    type Error = Error;

    #[inline]
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Error> {
        self.value(key, true)
    }

    #[inline]
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.value(value, false)
    }

    #[inline]
    fn end(self) -> Result<(), Error> {
        self.finish()
    }
}
