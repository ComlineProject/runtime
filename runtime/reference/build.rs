// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! On bare metal, the QEMU machine it runs on (README.md): its memory layout,
//! and `cfg(machine)` for src/bare.rs.

use std::env::var;

fn main() {
    println!("cargo:rerun-if-changed=bare");
    println!("cargo:rustc-check-cfg=cfg(machine, values(\"mps2\", \"versatile\", \"virt\"))");
    if var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    let target = var("TARGET").unwrap();
    let machine = match target.split('-').next().unwrap() {
        arch if ["thumbv6m", "thumbv7m", "thumbv7em"].contains(&arch) => "mps2",
        "armv4t" | "armebv7r" => "versatile",
        arch if arch.starts_with("riscv32") => "virt",
        _ => panic!("no QEMU machine for {target}: add one to bare/ and src/bare.rs"),
    };
    println!("cargo:rustc-cfg=machine=\"{machine}\"");
    let dir = var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/bare/{machine}.ld");
    // Big-endian Arm since v6 keeps its instructions little-endian.
    if target.starts_with("armeb") {
        println!("cargo:rustc-link-arg-bins=--be8");
    }
}
