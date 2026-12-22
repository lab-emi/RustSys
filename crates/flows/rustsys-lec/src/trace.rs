// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Concrete event traces for cases where an inductive state relation was not found.

#![deny(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use rustsys_check::{
    circ::{B, Circuit},
    netlist::{NetModel, trace},
    prove::Rng,
    rtl::RtlModel,
};

use crate::Counterexample;

struct State {
    q: u32,
    falling: bool,
    next: B,
    reset: B,
    reset_value: bool,
}

/// Looks for an observable difference after one common reset in a single clock domain.
/// Both sides must have been fully initialized by that event. A simulation match never
/// changes the verdict. The CEX records every applied input frame through the failure.
pub(super) fn find(
    c: &Circuit,
    gold: &RtlModel,
    gate: &NetModel,
    deadline: Instant,
) -> Option<Counterexample> {
    if c.defs.len() > 262_144 || gold.states.is_empty() || gate.seq.is_empty() {
        return None;
    }
    let ports: Vec<_> = gold
        .inputs
        .iter()
        .flat_map(|(name, bits, scalar)| {
            bits.iter().enumerate().map(move |(i, bit)| {
                (
                    if *scalar {
                        name.clone()
                    } else {
                        format!("{name}[{i}]")
                    },
                    *bit,
                )
            })
        })
        .collect();
    if ports.len() > 4096 {
        return None;
    }
    let inputs: BTreeMap<_, _> = ports
        .iter()
        .enumerate()
        .map(|(i, (_, v))| (*v, i))
        .collect();
    let mut clock = None;
    let mut assertion = BTreeMap::new();
    let mut states = Vec::new();
    let mut add = |q, clk, next, reset, reset_value, latch| {
        if latch {
            return None;
        }
        let B::V(v) = clk else { return None };
        let (source, falling) = trace(c, v)?;
        let index = *inputs.get(&source)?;
        if clock.replace(index).is_some_and(|old| old != index) {
            return None;
        }
        match reset {
            B::F => return None,
            B::V(active) => {
                let (v, inv) = trace(c, active)?;
                let index = *inputs.get(&v)?;
                if assertion.insert(index, !inv).is_some_and(|old| old == inv) {
                    return None;
                }
            }
            B::T => {}
        }
        states.push(State {
            q,
            falling,
            next,
            reset,
            reset_value,
        });
        Some(())
    };
    for state in &gold.states {
        let (reset, value) = state.arst?;
        add(state.q, state.clk, state.next, reset, value, state.latch)?;
    }
    for state in &gate.seq {
        let (reset, value) = match (state.clear, state.preset) {
            (B::F, preset) => (preset, true),
            (clear, B::F) => (clear, false),
            _ => return None,
        };
        add(state.iq, state.clk, state.next, reset, value, state.latch)?;
    }
    let clock = clock?;
    if assertion.contains_key(&clock) {
        return None;
    }
    let mut outputs = Vec::new();
    for (name, bits, scalar) in &gold.outputs {
        let gate_bits = gate.outputs.get(name)?;
        if gate_bits.len() != bits.len() {
            return None;
        }
        for (i, (&a, &b)) in bits.iter().zip(gate_bits).enumerate() {
            let name = if *scalar {
                name.clone()
            } else {
                format!("{name}[{i}]")
            };
            outputs.push((name, a, b));
        }
    }
    let roots: Vec<_> = outputs
        .iter()
        .flat_map(|(_, a, b)| [*a, *b])
        .chain(states.iter().flat_map(|s| [s.next, s.reset]))
        .collect();
    let order = c.order(&roots).ok()?;
    let known: BTreeSet<_> = inputs
        .keys()
        .copied()
        .chain(states.iter().map(|s| s.q))
        .collect();
    if order.iter().any(|v| c.is_free(*v) && !known.contains(v)) {
        return None;
    }
    let mut rng = Rng(0xa6bf_07db_c13a_e2e9);
    let mut free = vec![0u64; c.defs.len()];
    let mut values = Vec::new();
    let mut history = Vec::new();
    for frame in 0..96 {
        if Instant::now() >= deadline {
            return None;
        }
        let mut applied: Vec<_> = ports.iter().map(|_| rng.next()).collect();
        for (&index, &active) in &assertion {
            applied[index] = if (frame == 0) == active { u64::MAX } else { 0 };
        }
        let rising = frame % 2 == 1;
        applied[clock] = if rising { u64::MAX } else { 0 };
        for ((_, v), bits) in ports.iter().zip(&applied) {
            free[*v as usize] = *bits;
        }
        c.eval_dense(&order, &|v| free[v as usize], &mut values);
        for state in &states {
            let reset = Circuit::value_dense(state.reset, &values);
            let prior = free[state.q as usize];
            let next = if frame != 0 && rising != state.falling {
                Circuit::value_dense(state.next, &values)
            } else {
                prior
            };
            free[state.q as usize] = (next & !reset) | if state.reset_value { reset } else { 0 };
        }
        c.eval_dense(&order, &|v| free[v as usize], &mut values);
        history.push(applied);
        for (name, a, b) in &outputs {
            let diff = Circuit::value_dense(*a, &values) ^ Circuit::value_dense(*b, &values);
            if diff == 0 {
                continue;
            }
            let lane = diff.trailing_zeros();
            let trace: Vec<Vec<_>> = history
                .iter()
                .map(|frame| {
                    ports
                        .iter()
                        .zip(frame)
                        .map(|((name, _), bits)| (name.clone(), (bits >> lane) & 1 == 1))
                        .collect()
                })
                .collect();
            return Some(Counterexample {
                kind: "reset-trace".into(),
                bit: name.clone(),
                inputs: trace.last()?.clone(),
                trace,
            });
        }
    }
    None
}
