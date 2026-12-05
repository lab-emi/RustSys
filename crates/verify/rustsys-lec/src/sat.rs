// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Aggregate CDCL budgets. FRAIG, model validation and final SAT queries share the same meter.

#![deny(unsafe_code)]

use std::time::Instant;

use rustsys_check::sat::{Limits, Statistics, with_limits};

use crate::{ResourceLimits, Stop, now_before};

pub(super) fn bounded<T>(
    start: Instant,
    limits: ResourceLimits,
    work: impl FnOnce(Instant) -> Result<T, Stop>,
    decisive_counterexample: impl FnOnce(&T) -> bool,
) -> (Result<T, Stop>, Statistics) {
    if limits.max_conflicts == 0 {
        return (
            Err(Stop::limit("aggregate SAT conflict budget is zero")),
            Statistics::default(),
        );
    }
    let Some(deadline) = start.checked_add(limits.timeout) else {
        return (
            Err(Stop::limit("timeout is outside the supported clock range")),
            Statistics::default(),
        );
    };
    let (result, stats) = with_limits(
        Limits {
            max_conflicts: limits.max_conflicts,
            deadline,
        },
        || {
            now_before(deadline)?;
            work(deadline)
        },
    );
    let outcome = if result.as_ref().is_ok_and(decisive_counterexample) {
        result
    } else if Instant::now() >= deadline {
        Err(Stop::limit("proof deadline reached"))
    } else if stats.conflicts >= limits.max_conflicts {
        Err(Stop::limit(format!(
            "aggregate SAT conflict budget reached ({})",
            limits.max_conflicts
        )))
    } else {
        result
    };
    (outcome, stats)
}
