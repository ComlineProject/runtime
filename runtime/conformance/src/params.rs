// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! JSON params where the runtime has no JSON format of its own: it needs
//! `std`, and an envelope doesn't. So that an envelope's cases still run there,
//! this writes the params they carry, as an application that brought its own
//! format would. The format's own cases aren't answered with it (`ships`, in
//! engine.rs).

use serde::{Deserialize, Serialize};

use comline_runtime::contract::{
    BufMut, RuntimeError, SerializationCause, WireFormat, FORMAT_JSON,
};

pub struct Json;

impl WireFormat for Json {
    fn name(&self) -> &'static str {
        FORMAT_JSON
    }

    fn encode<T: Serialize + ?Sized>(
        &self,
        value: &T,
        out: &mut dyn BufMut,
    ) -> Result<(), RuntimeError> {
        let json = serde_json::to_vec(value).map_err(|_| RuntimeError::Encode {
            cause: SerializationCause::Other,
        })?;
        out.put_slice(&json);
        Ok(())
    }

    fn decode<'de, T: Deserialize<'de>>(&self, _: &'de [u8]) -> Result<T, RuntimeError> {
        Err(RuntimeError::Decode {
            cause: SerializationCause::Unsupported,
        })
    }
}
