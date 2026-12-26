// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `comline-reference` with no operating system: the same questions and
//! answers, on a microcontroller's core that QEMU emulates (README.md). Its
//! stdin and stdout are QEMU's own, by semihosting: a trap instruction the
//! emulator takes as a call.
//!
//! One core, its privileged mode, and no interrupt turned on: the allocator
//! here, `portable-atomic`'s `unsafe-assume-single-core` and the conformance
//! crate's `intern` count on it.

extern crate alloc;

use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::ptr::{self, NonNull};

use linked_list_allocator::Heap;

// --- Reset ---

// The vector table: the stack, the reset handler, and one handler for every
// fault.
#[cfg(machine = "mps2")]
global_asm!(
    ".section .first, \"a\", %progbits",
    ".word stack_top",
    ".word {start}",
    ".rept 14",
    ".word {fault}",
    ".endr",
    ".text",
    start = sym start,
    fault = sym fault,
);

// Classic Arm: the vectors are instructions, reset's first.
#[cfg(machine = "versatile")]
global_asm!(
    ".section .first, \"ax\", %progbits",
    ".arm",
    "b 1f",
    ".rept 7",
    "b 2f",
    ".endr",
    "1: ldr sp, =stack_top",
    "bl {start}",
    // The mode a fault runs in has a stack of its own, not set until here.
    "2: ldr sp, =stack_top",
    "bl {fault}",
    ".ltorg",
    ".text",
    start = sym start,
    fault = sym fault,
);

#[cfg(target_arch = "riscv32")]
global_asm!(
    ".section .first, \"ax\", @progbits",
    ".option push",
    ".option arch, +zicsr",
    "la sp, stack_top",
    "la t0, 1f",
    "csrw mtvec, t0",
    "j {start}",
    ".balign 4",
    "1: j {fault}",
    ".option pop",
    ".text",
    start = sym start,
    fault = sym fault,
);

#[no_mangle]
extern "C" fn start() -> ! {
    // Thumb v6-M code runs on a Cortex-M3 here, which reads unaligned words
    // where a Cortex-M0 faults. `CCR.UNALIGN_TRP` makes it fault too. (Of the
    // Arm targets, v6-M is the one without atomic read-modify-write.)
    #[cfg(all(machine = "mps2", not(target_has_atomic = "ptr")))]
    // SAFETY: the Configuration and Control Register, on every v7-M core.
    unsafe {
        let ccr = 0xe000_ed14 as *mut u32;
        ccr.write_volatile(ccr.read_volatile() | 1 << 3);
    }

    // An Armv4T core reads an unaligned word rotated, silently: `SCTLR.A` makes
    // it fault instead, so a wrong one is seen.
    #[cfg(all(machine = "versatile", not(target_has_atomic = "ptr")))]
    // SAFETY: the system control register, in the privileged mode of reset.
    unsafe {
        asm!(
            "mrc p15, 0, {0}, c1, c0, 0",
            "orr {0}, {0}, #2",
            "mcr p15, 0, {0}, c1, c0, 0",
            out(reg) _,
            options(nostack),
        );
    }

    // SAFETY: the linker script keeps this range for the heap alone, and
    // nothing has allocated yet.
    unsafe {
        let start = &raw mut heap_start;
        let size = &raw const heap_end as usize - start as usize;
        (*HEAP.0.get()).init(start, size);
    }
    serve();
    exit(true)
}

extern "C" fn fault() -> ! {
    let _ = writeln!(Stderr, "comline-reference: a processor fault");
    exit(false)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(Stderr, "comline-reference: {info}");
    exit(false)
}

// --- Memory ---

extern "C" {
    static mut heap_start: u8;
    static heap_end: u8;
}

struct OneCore(UnsafeCell<Heap>);

// SAFETY: one core, and no interrupt handler: nothing else is ever in here.
unsafe impl Sync for OneCore {}

#[global_allocator]
static HEAP: OneCore = OneCore(UnsafeCell::new(Heap::empty()));

// SAFETY: `Heap` keeps the contract; see `Sync` for the exclusive access.
unsafe impl GlobalAlloc for OneCore {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        (*self.0.get())
            .allocate_first_fit(layout)
            .map_or(ptr::null_mut(), NonNull::as_ptr)
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        (*self.0.get()).deallocate(NonNull::new_unchecked(at), layout)
    }
}

// --- Semihosting ---

const SYS_OPEN: usize = 0x01;
const SYS_WRITE: usize = 0x05;
const SYS_READ: usize = 0x06;
const SYS_EXIT: usize = 0x18;

/// Modes to open `:tt`, the console, with: each is another of QEMU's streams.
const STDIN: usize = 0;
const STDOUT: usize = 4;
const STDERR: usize = 8;

/// # Safety
///
/// `arg` is what `op` takes: for all but `SYS_EXIT`, the address of its
/// arguments ([`words`]), whose own pointers are good for what it reads and
/// writes.
unsafe fn semihosting(op: usize, arg: usize) -> isize {
    let result;
    #[cfg(machine = "mps2")]
    asm!("bkpt #0xab", inlateout("r0") op => result, in("r1") arg, options(nostack));
    // In Arm state it is a supervisor call, whose return address QEMU may put
    // in `lr`.
    #[cfg(machine = "versatile")]
    asm!("svc #0x123456", inlateout("r0") op => result, in("r1") arg, out("lr") _, options(nostack));
    // These three instructions, uncompressed and in one page, are the call.
    #[cfg(target_arch = "riscv32")]
    asm!(
        ".option push",
        ".option norvc",
        ".balign 16",
        "slli x0, x0, 0x1f",
        "ebreak",
        "srai x0, x0, 7",
        ".option pop",
        inlateout("a0") op => result,
        in("a1") arg,
        options(nostack),
    );
    result
}

/// A call's arguments as QEMU reads them: its Arm is little-endian there,
/// whatever the core has been set to.
fn words(args: [usize; 3]) -> [usize; 3] {
    args.map(usize::to_le)
}

fn open(mode: usize) -> usize {
    let name = c":tt";
    let args = words([name.as_ptr() as usize, mode, name.to_bytes().len()]);
    // SAFETY: a C string and its length.
    unsafe { semihosting(SYS_OPEN, args.as_ptr() as usize) as usize }
}

/// How much of `into` was filled: 0 when stdin has ended.
fn read(stdin: usize, into: &mut [u8]) -> usize {
    let args = words([stdin, into.as_mut_ptr() as usize, into.len()]);
    // SAFETY: `into` is writable for its length.
    let left = unsafe { semihosting(SYS_READ, args.as_ptr() as usize) };
    match usize::try_from(left) {
        Ok(left) if left <= into.len() => into.len() - left,
        _ => panic!("reading stdin failed"),
    }
}

fn write(stream: usize, mut bytes: &[u8]) -> Result<(), fmt::Error> {
    while !bytes.is_empty() {
        let args = words([stream, bytes.as_ptr() as usize, bytes.len()]);
        // SAFETY: `bytes` is readable for its length.
        let left = unsafe { semihosting(SYS_WRITE, args.as_ptr() as usize) };
        match usize::try_from(left) {
            Ok(left) if left < bytes.len() => bytes = &bytes[bytes.len() - left..],
            _ => return Err(fmt::Error),
        }
    }
    Ok(())
}

struct Stderr;

impl Write for Stderr {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        write(open(STDERR), text.as_bytes())
    }
}

/// Ends QEMU: with status 0, or 1.
fn exit(well: bool) -> ! {
    // `ADP_Stopped_ApplicationExit`, or `ADP_Stopped_RunTimeErrorUnknown`.
    let reason = if well { 0x20026 } else { 0x20023 };
    loop {
        // SAFETY: on a 32-bit core the reason is the argument itself.
        unsafe { semihosting(SYS_EXIT, reason) };
    }
}

// --- Serving ---

/// Answers each line of stdin until it ends, as `comline_reference::serve`.
fn serve() {
    let (stdin, stdout) = (open(STDIN), open(STDOUT));
    let mut chunk = [0; 1024];
    let mut pending = Vec::new();
    loop {
        let filled = read(stdin, &mut chunk);
        if filled == 0 {
            break;
        }
        for part in chunk[..filled].split_inclusive(|&b| b == b'\n') {
            pending.extend_from_slice(part);
            if part.ends_with(b"\n") {
                answer(stdout, &pending);
                pending.clear();
            }
        }
    }
    if !pending.is_empty() {
        answer(stdout, &pending);
    }
}

fn answer(stdout: usize, line: &[u8]) {
    let reply = comline_reference::handle_bytes(line);
    write(stdout, reply.as_bytes()).expect("stdout takes the reply");
}
