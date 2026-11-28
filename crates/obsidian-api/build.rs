// SPDX-License-Identifier: Apache-2.0

fn main() {
    // Release builds embed web/dist. Rebuild this crate whenever the built
    // frontend changes, so the binary never ships a stale interface.
    println!("cargo:rerun-if-changed=../../web/dist");
}
