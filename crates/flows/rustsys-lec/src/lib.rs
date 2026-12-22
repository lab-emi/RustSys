// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Native logic equivalence with a Boolean cut at every matched opaque interface.

#![deny(unsafe_code)]

mod fraig;
mod model;
mod sat;
mod state_map;
mod trace;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusteda_formats::liberty;
use rustsys_check::{Verdict, circ::Circuit};
use serde::Serialize;

/// Aggregate proof limits. Exhaustion leaves the result unverified.
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    pub max_conflicts: u64,
    pub timeout: Duration,
    pub source_bytes: usize,
    pub library_bytes: usize,
    pub circuit_definitions: usize,
    pub state_bits: usize,
    pub discovery_work: u64,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_conflicts: 2_000_000,
            timeout: Duration::from_secs(60),
            source_bytes: 16 << 20,
            library_bytes: 128 << 20,
            circuit_definitions: 4_000_000,
            state_bits: 32_768,
            discovery_work: 512_000_000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub gold: Vec<PathBuf>,
    pub gate: PathBuf,
    pub libs: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<(String, String)>,
    pub blackboxes: Vec<String>,
    pub top: Option<String>,
    pub assume_full_case: bool,
    pub limits: ResourceLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Equivalent,
    NotEquivalent,
    Unverified,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equivalent => "equivalent",
            Self::NotEquivalent => "not_equivalent",
            Self::Unverified => "unverified",
        }
    }
}

/// A satisfying assignment for a named output or transition obligation.
#[derive(Debug, Clone, Serialize)]
pub struct Counterexample {
    pub kind: String,
    pub bit: String,
    pub inputs: Vec<(String, bool)>,
    /// A concrete sequence of input valuations when the failure was observed after reset.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<Vec<(String, bool)>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub ok: bool,
    pub status: Status,
    pub proof_outputs: usize,
    pub matched_state_bits: usize,
    pub renamed_state_bits: usize,
    pub inverted_state_bits: usize,
    pub encoded_state_bits: usize,
    pub duplicated_state_bits: usize,
    pub reset_reachable: bool,
    pub sat_calls: usize,
    pub sat_conflicts: u64,
    pub cex: Option<Counterexample>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub wall_ms: u128,
}

#[derive(Debug)]
struct Stop(&'static str, String);

impl Stop {
    fn input(message: impl Into<String>) -> Self {
        Self("LEC002", message.into())
    }
    fn limit(message: impl Into<String>) -> Self {
        Self("LEC003", message.into())
    }
}

fn now_before(deadline: Instant) -> Result<(), Stop> {
    if Instant::now() >= deadline {
        Err(Stop::limit("proof deadline reached"))
    } else {
        Ok(())
    }
}

fn source(path: &Path, remaining: &mut usize) -> Result<String, Stop> {
    let error = |e| Stop::input(format!("cannot read {}: {e}", path.display()));
    let file = std::fs::File::open(path).map_err(error)?;
    let mut text = String::new();
    file.take((*remaining as u64).saturating_add(1))
        .read_to_string(&mut text)
        .map_err(error)?;
    *remaining = remaining.checked_sub(text.len()).ok_or_else(|| {
        Stop::limit(format!(
            "byte budget reached while reading {}",
            path.display()
        ))
    })?;
    Ok(text)
}

fn prove(options: &Options, deadline: Instant) -> Result<fraig::Outcome, Stop> {
    if options.gold.is_empty() {
        return Err(Stop::input("at least one --gold file is required"));
    }
    let mut source_bytes = options.limits.source_bytes;
    let mut gold = Vec::with_capacity(options.gold.len());
    for path in &options.gold {
        now_before(deadline)?;
        let text = source(path, &mut source_bytes)?;
        gold.push((path.display().to_string(), text));
    }
    let gate = source(&options.gate, &mut source_bytes)?;
    let mut library_bytes = options.limits.library_bytes;
    let mut libs = Vec::new();
    let mut unread = Vec::new();
    for path in &options.libs {
        now_before(deadline)?;
        let text = source(path, &mut library_bytes)?;
        let name = path.display().to_string();
        libs.push(liberty::read_text(&text, &name).map_err(|e| Stop::input(e.to_string()))?);
        unread.extend(rustsys_check::liberty::unread(&text, &name).map_err(Stop::input)?);
    }
    now_before(deadline)?;
    let mut circuit = Circuit::new();
    let (reference, gate) = model::build(
        &mut circuit,
        &gold,
        &gate,
        &libs,
        &unread,
        options,
        deadline,
    )?;
    if circuit.defs.len() > options.limits.circuit_definitions
        || reference.states.len().saturating_add(gate.seq.len()) > options.limits.state_bits
    {
        return Err(Stop::limit(
            "transition relation exceeds the circuit or state budget",
        ));
    }
    now_before(deadline)?;
    Ok(fraig::prove(circuit, &reference, gate, options, deadline))
}

/// Checks all output bits and state-transition obligations in process.
pub fn check(options: &Options) -> Report {
    let start = Instant::now();
    let limits = options.limits;
    let mut report = Report {
        schema: "rusteda.v1",
        status: Status::Unverified,
        ok: false,
        proof_outputs: 0,
        matched_state_bits: 0,
        renamed_state_bits: 0,
        inverted_state_bits: 0,
        encoded_state_bits: 0,
        duplicated_state_bits: 0,
        reset_reachable: false,
        sat_calls: 0,
        sat_conflicts: 0,
        cex: None,
        code: None,
        message: None,
        wall_ms: 0,
    };
    let (outcome, stats) = sat::bounded(
        start,
        limits,
        |deadline| prove(options, deadline),
        fraig::Outcome::has_counterexample,
    );
    report.sat_calls = stats.calls;
    report.sat_conflicts = stats.conflicts;
    match outcome {
        Ok(fraig::Outcome {
            report: result,
            duplicates,
            witness,
        }) => {
            report.proof_outputs = result.outputs_checked;
            report.matched_state_bits = result.state_pairs_checked + result.encoded_state_bits;
            report.encoded_state_bits = result.encoded_state_bits;
            report.duplicated_state_bits = duplicates;
            report.reset_reachable = duplicates > 0
                || result.encoded_state_bits > 0
                || !result.constant_states_checked.is_empty()
                || !result.equivalent_states_checked.is_empty();
            report.renamed_state_bits = result
                .discovered_states
                .iter()
                .filter(|(_, mapping)| mapping.starts_with("cell "))
                .count();
            report.inverted_state_bits = result.inverted_state_pairs;
            match result.verdict {
                Verdict::Equivalent => report.status = Status::Equivalent,
                Verdict::NotEquivalent => {
                    report.status = Status::NotEquivalent;
                    if let Some(mismatch) = result.mismatches.into_iter().next() {
                        report.cex = Some(Counterexample {
                            kind: mismatch.kind,
                            bit: mismatch.name,
                            inputs: mismatch.counterexample,
                            trace: Vec::new(),
                        });
                    }
                }
                Verdict::InitialStateRefinement => {
                    report.code = Some("LEC004");
                    report.message =
                        Some("proof required a choice of unspecified initial state".into());
                }
                Verdict::Undecided => {
                    report.code = Some("LEC003");
                    report.message = result.undecided.into_iter().next();
                }
                Verdict::Error => {
                    report.code = Some("LEC002");
                    report.message = result.errors.into_iter().next();
                }
            }
            if let Some(witness) = witness {
                report.status = Status::NotEquivalent;
                report.cex = Some(witness);
                report.code = None;
                report.message = None;
            }
        }
        Err(Stop(code, text)) => {
            report.code = Some(code);
            report.message = Some(text);
        }
    }
    report.ok = report.status == Status::Equivalent;
    report.wall_ms = start.elapsed().as_millis();
    report
}
