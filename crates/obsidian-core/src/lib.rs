// SPDX-License-Identifier: Apache-2.0

//! Core domain logic for Obsidian: event types, the process tree, enrichment
//! and the rule engine.
//!
//! This crate performs no I/O and contains no Linux-specific code, so all of
//! its logic can be unit-tested anywhere, without root or eBPF.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
