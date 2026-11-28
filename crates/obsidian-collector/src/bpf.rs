// SPDX-License-Identifier: Apache-2.0

//! The compiled eBPF programs and the Rust types generated from `events.h`.

#![allow(unsafe_code, clippy::all, clippy::pedantic)]

mod skel {
    include!(concat!(env!("OUT_DIR"), "/process.skel.rs"));
}

pub use skel::*;

// SAFETY: these are plain C structs made only of integers and integer arrays,
// so every bit pattern is a valid value. That's what `plain` requires to copy
// them from raw ring buffer bytes.
unsafe impl plain::Plain for types::event_header {}
unsafe impl plain::Plain for types::exec_event {}
unsafe impl plain::Plain for types::exit_event {}
unsafe impl plain::Plain for types::fork_event {}
