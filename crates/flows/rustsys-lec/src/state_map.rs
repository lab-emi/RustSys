// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! State-proposal bounds and the transitive closure of observable implementation state.

#![deny(unsafe_code)]

use rustsys_check::{
    ObligationExport,
    circ::{B, Circuit},
    netlist::NetModel,
};

use super::ResourceLimits;

pub(super) fn discovery(limits: &ResourceLimits) -> ObligationExport {
    let mut options = ObligationExport::new(Default::default());
    options.initial_state_map = true;
    options.max_discovery_definitions = limits.circuit_definitions;
    options.max_discovery_work = limits.discovery_work;
    options.max_discovery_support_entries = options
        .max_discovery_support_entries
        .min(limits.circuit_definitions.saturating_mul(8));
    options
}

/// Remove state only after traversing outputs and the entire transition cone of
/// each surviving state, including clocks, enables and asynchronous controls.
pub(super) fn prune_unobservable(circuit: &Circuit, gate: &mut NetModel) {
    let mut roots: Vec<_> = gate.outputs.values().flatten().copied().collect();
    let mut owners = vec![None; circuit.defs.len()];
    for (index, state) in gate.seq.iter().enumerate() {
        owners[state.iq as usize] = Some(index);
    }
    let mut marked = vec![false; circuit.defs.len()];
    let mut live = vec![false; gate.seq.len()];
    while let Some(root) = roots.pop() {
        let B::V(v) = root else { continue };
        if std::mem::replace(&mut marked[v as usize], true) {
            continue;
        }
        if let Some(i) = owners[v as usize] {
            live[i] = true;
            let state = &gate.seq[i];
            roots.extend(
                [state.next, state.clk, state.clear, state.preset]
                    .into_iter()
                    .filter(|b| matches!(b, B::V(_))),
            );
        } else {
            roots.extend(circuit.fanins(v).into_iter().map(B::V));
        }
    }
    let mut index = 0;
    gate.seq.retain(|_| {
        let used = live[index];
        index += 1;
        used
    });
}

/// Eliminate physical copies only when the reset base and every one-step
/// obligation agree. Fingerprints are candidate filters; an inconclusive
/// comparison leaves both elements in the transition relation.
pub(super) fn coalesce_reset_duplicates(
    circuit: &mut Circuit,
    reference: &rustsys_check::rtl::RtlModel,
    gate: &mut NetModel,
    deadline: std::time::Instant,
    budget: u64,
) -> usize {
    use rustsys_check::prove::{Proof, Rng, equal};
    use std::collections::{BTreeMap, BTreeSet};

    if gate.seq.len() < 2 {
        return 0;
    }
    let input_vars: BTreeSet<_> = reference
        .inputs
        .iter()
        .flat_map(|(_, vars, _)| vars.iter().copied())
        .collect();
    let primary = |c: &Circuit, term: B| match term {
        B::F => false,
        B::T => true,
        B::V(v) => {
            rustsys_check::netlist::trace(c, v).is_some_and(|(v, _)| input_vars.contains(&v))
        }
    };
    let terms = |s: &rustsys_check::netlist::SeqInst| [s.clk, s.clear, s.preset, s.next];
    let roots: Vec<_> = gate.seq.iter().flat_map(terms).collect();
    let Ok(order) = circuit.order(&roots) else {
        return 0;
    };
    let mut random = Rng(0x2d0b_d512_8c71_b4a3);
    let words: Vec<_> = circuit.defs.iter().map(|_| random.next()).collect();
    let mut values = Vec::new();
    circuit.eval_dense(&order, &|v| words[v as usize], &mut values);
    let mut groups = BTreeMap::<[u64; 4], Vec<usize>>::new();
    let mut removed = BTreeSet::new();
    let mut queries = 0;
    for (i, state) in gate.seq.iter().enumerate() {
        if state.latch || !(primary(circuit, state.clear) || primary(circuit, state.preset)) {
            continue;
        }
        if std::time::Instant::now() >= deadline || queries >= 4096 {
            break;
        }
        let signature = terms(state).map(|term| Circuit::value_dense(term, &values));
        let candidates = groups.entry(signature).or_default();
        let mut duplicate = false;
        for &j in candidates.iter().take(16) {
            let other = &gate.seq[j];
            // Every differing term is proved over the original pair of arbitrary states.
            let mut proof = true;
            for (a, b) in terms(state).into_iter().zip(terms(other)) {
                if a != b {
                    queries += 1;
                    if !matches!(
                        equal(circuit, a, b, B::T, budget, &mut random),
                        Ok(Proof::Holds)
                    ) {
                        proof = false;
                        break;
                    }
                }
            }
            if proof && circuit.define(state.iq, B::V(other.iq)) {
                removed.insert(i);
                duplicate = true;
                break;
            }
        }
        if !duplicate {
            candidates.push(i);
        }
    }
    let mut index = 0;
    gate.seq.retain(|_| {
        let keep = !removed.contains(&index);
        index += 1;
        keep
    });
    removed.len()
}
