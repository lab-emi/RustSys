// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

use super::Effort;

/// The optimization passes of each effort, in order (SYNTH-REQ-0412, SYNTH-REQ-0710).
pub fn optimization_steps(effort: Effort) -> &'static [&'static str] {
    const LOW: &[&str] = &["sweep"];
    const MEDIUM: &[&str] = &[
        "sweep",
        "mux_decode",
        "merge",
        "balance",
        "rewrite",
        "refactor",
        "resub",
        "rewrite",
        "rewrite_zero",
        "rewrite",
        "balance",
        "mux_merge",
        "sweep",
    ];
    const HIGH: &[&str] = &[
        "sweep",
        "mux_decode",
        "merge",
        "balance",
        "rewrite",
        "refactor",
        "resub",
        "rewrite",
        "rewrite_zero",
        "rewrite",
        "balance",
        "mux_merge",
        "sweep",
        "merge",
        "rewrite_zero",
        "balance",
        "refactor",
        "resub",
        "rewrite",
        "refactor",
        "balance",
    ];
    match effort {
        Effort::Low => LOW,
        Effort::Medium => MEDIUM,
        Effort::High => HIGH,
    }
}
