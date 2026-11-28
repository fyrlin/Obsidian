// SPDX-License-Identifier: Apache-2.0

//! Event collection: loads the eBPF probes into the kernel, polls the ring
//! buffer and decodes raw kernel events into `obsidian-core` types.
//! Also provides the replay event source used for tests and demos.
//!
//! Linux-only.
