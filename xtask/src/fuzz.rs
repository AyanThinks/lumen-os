//! `cargo xtask fuzz [N]`: build the seed inputs, then run the mutation fuzzer (`tests/fuzz.rs`).
//!
//! The fuzzer is a test target because the workspace builds with `panic = "abort"` and Cargo
//! always uses unwinding for tests, so each case can be isolated with `catch_unwind`.

use crate::{Result, sh};

pub fn run(iterations: usize) -> Result {
    crate::image::build_all()?; // ELF seeds
    crate::compat::build()?; // PE seeds
    sh(crate::image::cargo(".")
        .args(["test", "-p", "xtask", "--test", "fuzz", "--", "--nocapture"])
        .env("FUZZ_ITERS", iterations.to_string()))
}
