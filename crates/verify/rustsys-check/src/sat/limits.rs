// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! A proof run's aggregate conflict counter and deadline, shared by its incremental solvers.

#![deny(unsafe_code)]

use std::cell::Cell;
use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_conflicts: u64,
    pub deadline: Instant,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Statistics {
    pub calls: usize,
    pub conflicts: u64,
}

#[derive(Clone, Copy)]
struct Accounting {
    limits: Limits,
    stats: Statistics,
}

thread_local! {
    static RUN: Cell<Option<Accounting>> = const { Cell::new(None) };
}

/// Measures every SAT call made by a synchronous proof, including model and FRAIG queries.
pub fn with_limits<T>(limits: Limits, proof: impl FnOnce() -> T) -> (T, Statistics) {
    struct Restore(Option<Accounting>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RUN.with(|state| state.set(self.0));
        }
    }
    let _restore = Restore(RUN.with(|state| {
        state.replace(Some(Accounting {
            limits,
            stats: Statistics::default(),
        }))
    }));
    let result = proof();
    let stats = RUN.with(|state| {
        state
            .get()
            .map_or_else(Statistics::default, |state| state.stats)
    });
    (result, stats)
}

pub(crate) fn remaining() -> Option<(u64, Instant)> {
    RUN.with(|state| {
        state.get().map(|state| {
            (
                state
                    .limits
                    .max_conflicts
                    .saturating_sub(state.stats.conflicts),
                state.limits.deadline,
            )
        })
    })
}

pub(crate) fn count(conflicts: u64) {
    RUN.with(|state| {
        if let Some(mut value) = state.get() {
            value.stats.calls = value.stats.calls.saturating_add(1);
            value.stats.conflicts = value.stats.conflicts.saturating_add(conflicts);
            state.set(Some(value));
        }
    });
}

pub(crate) fn checkpoint() -> Result<(), rusteda_core::job::Cancelled> {
    if remaining().is_some_and(|(_, deadline)| Instant::now() >= deadline) {
        Err(rusteda_core::job::Cancelled)
    } else {
        Ok(())
    }
}
