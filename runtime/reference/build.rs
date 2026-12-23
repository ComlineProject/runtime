// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! On bare metal, the memory layout of the QEMU machine it runs on (README.md).

use std::env::var;

fn main() {
    println!("cargo:rerun-if-changed=bare");
    if var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    let machine = match var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("arm") => "mps2",
        Ok("riscv32") => "virt",
        other => panic!("no QEMU machine for {other:?}: add one to bare/ and src/bare.rs"),
    };
    let dir = var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/bare/{machine}.ld");
}
