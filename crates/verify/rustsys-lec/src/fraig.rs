// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! FRAIG sweeping and induction over the shared Boolean transition relation.

#![deny(unsafe_code)]

use std::time::Instant;

use rustsys_check::{
    CheckOptions, CheckReport, Verdict, circ::Circuit, netlist::NetModel, rtl::RtlModel,
};

use crate::{Counterexample, Options, state_map, trace};

pub(super) struct Outcome {
    pub report: CheckReport,
    pub duplicates: usize,
    pub witness: Option<Counterexample>,
}

impl Outcome {
    pub fn has_counterexample(&self) -> bool {
        self.report.verdict == Verdict::NotEquivalent || self.witness.is_some()
    }
}

pub(super) fn prove(
    mut circuit: Circuit,
    gold: &RtlModel,
    mut gate: NetModel,
    options: &Options,
    deadline: Instant,
) -> Outcome {
    state_map::prune_unobservable(&circuit, &mut gate);
    let budget = options.limits.max_conflicts;
    let checker = CheckOptions {
        budget,
        model_budget: budget,
        lemma_budget: budget.min(2_000),
        assume_full_case: options.assume_full_case,
        ..Default::default()
    };
    let discovery = state_map::discovery(&options.limits);
    let duplicates = state_map::coalesce_reset_duplicates(
        &mut circuit,
        gold,
        &mut gate,
        deadline,
        checker.lemma_budget,
    );
    let report = rustsys_check::check_models(&circuit, gold, &gate, &checker, Some(&discovery));
    let witness = if matches!(report.verdict, Verdict::Undecided | Verdict::Error) {
        trace::find(&circuit, gold, &gate, deadline)
    } else {
        None
    };
    Outcome {
        report,
        duplicates,
        witness,
    }
}
