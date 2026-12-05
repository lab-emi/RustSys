// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Liberty interfaces and timing arcs at preserved macro boundaries.

use rustc_hash::{FxHashMap, FxHashSet};
use rusteda_core::job::{Ctx, JobError};
use rusteda_formats::{
    liberty::{Cell, Direction, Library, Table, TimingArc},
    verilog::{
        netlist::pin_group,
        write::{NlModule, NlRef},
    },
};

use crate::{
    SynthError,
    aig::{Aig, Lit},
    diagnostics::fail,
    elab::{Design, StateKind},
    electrical::Options,
};

#[derive(Debug)]
struct ClockArc<'a> {
    clock: usize,
    arc: &'a TimingArc,
}

#[derive(Debug, Default)]
struct PinArcs<'a> {
    launch: Vec<ClockArc<'a>>,
    setup: Vec<ClockArc<'a>>,
    hold: Vec<ClockArc<'a>>,
}

/// Bus bits are in Liberty declaration order (MSB of the connected vector first).
#[derive(Debug)]
pub(crate) struct Bus<'a> {
    pub name: &'a str,
    pub pins: Vec<usize>,
}

/// Sparse, per-pin arcs. A wide macro never needs a pin-by-pin timing matrix.
#[derive(Debug)]
pub(crate) struct MacroCell<'a> {
    pub raw: &'a Cell,
    pub library: &'a Library,
    pub pins: FxHashMap<&'a str, usize>,
    pub buses: Vec<Bus<'a>>,
    clocks: Vec<bool>,
    arcs: Vec<PinArcs<'a>>,
}

impl<'a> MacroCell<'a> {
    pub fn new(raw: &'a Cell, library: &'a Library) -> Self {
        let pins: FxHashMap<_, _> = raw
            .pins
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.as_str(), i))
            .collect();
        let mut bus_pins: Vec<(&str, Vec<(u32, &str)>)> = Vec::new();
        let mut by_bus = FxHashMap::default();
        for (i, p) in raw.pins.iter().enumerate() {
            if let Some((name, _)) = p.name.rsplit_once('[') {
                let id = *by_bus.entry(name).or_insert_with(|| {
                    bus_pins.push((name, Vec::new()));
                    bus_pins.len() - 1
                });
                bus_pins[id].1.push((i as u32, &p.name));
            }
        }
        let buses = bus_pins
            .into_iter()
            .filter(|(name, _)| !pins.contains_key(name))
            .filter_map(|(name, members)| {
                let bits = pin_group(members.into_iter(), name)?;
                let dir = raw.pins[bits[0] as usize].direction;
                bits.iter()
                    .all(|&bit| raw.pins[bit as usize].direction == dir)
                    .then(|| Bus {
                        name,
                        pins: bits.into_iter().map(|bit| bit as usize).collect(),
                    })
            })
            .collect();
        let mut clocks: Vec<_> = raw
            .pins
            .iter()
            .map(|p| p.direction == Direction::Input && p.is_clock)
            .collect();
        let arcs = raw
            .pins
            .iter()
            .map(|pin| {
                let mut out = PinArcs::default();
                for arc in &pin.arcs {
                    let group = match (pin.direction, arc.timing_type.as_str()) {
                        (Direction::Output, "rising_edge" | "falling_edge") => &mut out.launch,
                        (Direction::Input, "setup_rising" | "setup_falling") => &mut out.setup,
                        (Direction::Input, "hold_rising" | "hold_falling") => &mut out.hold,
                        _ => continue,
                    };
                    for name in arc.related_pin.split_whitespace() {
                        if let Some(&clock) = pins.get(name)
                            && raw.pins[clock].direction == Direction::Input
                        {
                            clocks[clock] = true;
                            group.push(ClockArc { clock, arc });
                        }
                    }
                }
                out
            })
            .collect();
        Self {
            raw,
            library,
            pins,
            buses,
            clocks,
            arcs,
        }
    }

    pub fn is_clock(&self, pin: usize) -> bool {
        self.clocks[pin]
    }

    pub fn has_setup(&self, pin: usize) -> bool {
        !self.clocks[pin] && !self.arcs[pin].setup.is_empty()
    }

    /// Per-transition loads in pF. Refinement uses the larger of the two
    /// when a net is represented by a single conservative capacitive load.
    pub fn input_caps(&self, pin: usize) -> [f64; 2] {
        let p = &self.raw.pins[pin];
        [
            p.rise_capacitance.unwrap_or(p.capacitance),
            p.fall_capacitance.unwrap_or(p.capacitance),
        ]
        .map(|cap| cap * self.library.cap_unit_pf)
    }

    pub fn launch(
        &self,
        pin: usize,
        clock_slew_ns: f64,
        load_pf: f64,
        active: impl Fn(usize) -> bool,
    ) -> [Option<(f64, f64)>; 2] {
        let arcs = &self.arcs[pin].launch;
        if arcs.is_empty() {
            // Interface-only macro outputs, like other untimed startpoints.
            return [Some((0.0, clock_slew_ns)); 2];
        }
        let unit = self.library.time_unit_ns;
        let slew = clock_slew_ns / unit;
        let load = load_pf / self.library.cap_unit_pf;
        let mut out: [Option<(f64, f64)>; 2] = [None; 2];
        for a in arcs.iter().filter(|a| active(a.clock)) {
            let arc = a.arc;
            for (slot, (delay, transition)) in out.iter_mut().zip([
                (&arc.cell_rise, &arc.rise_transition),
                (&arc.cell_fall, &arc.fall_transition),
            ]) {
                let Some(delay) = usable(delay) else { continue };
                let delay = delay.lookup_slew_load(slew, load) * unit;
                let next_slew = usable(transition).map_or(clock_slew_ns, |t| {
                    t.lookup_slew_load(slew, load).max(0.0) * unit
                });
                *slot = Some(slot.map_or((delay, next_slew), |(old_delay, old_slew)| {
                    (old_delay.max(delay), old_slew.max(next_slew))
                }));
            }
        }
        out
    }

    pub fn setup(
        &self,
        pin: usize,
        data_slew_ns: [f64; 2],
        clock_slew_ns: f64,
        active: impl Fn(usize) -> bool,
    ) -> [Option<f64>; 2] {
        self.constraint(&self.arcs[pin].setup, data_slew_ns, clock_slew_ns, active)
    }

    // Keep hold tables in the model. The optimizer propagates latest arrivals for
    // setup; minimum-delay verification remains an independent STA check.
    #[cfg(test)]
    fn hold(&self, pin: usize, data_slew_ns: [f64; 2], clock_slew_ns: f64) -> [Option<f64>; 2] {
        self.constraint(&self.arcs[pin].hold, data_slew_ns, clock_slew_ns, |_| true)
    }

    fn constraint(
        &self,
        arcs: &[ClockArc<'_>],
        data_slew_ns: [f64; 2],
        clock_slew_ns: f64,
        active: impl Fn(usize) -> bool,
    ) -> [Option<f64>; 2] {
        let unit = self.library.time_unit_ns;
        let clock = clock_slew_ns / unit;
        let mut out: [Option<f64>; 2] = [None; 2];
        for a in arcs.iter().filter(|a| active(a.clock)) {
            for (i, table) in [&a.arc.rise_constraint, &a.arc.fall_constraint]
                .into_iter()
                .enumerate()
            {
                let Some(t) = usable(table) else { continue };
                let data = data_slew_ns[i] / unit;
                let value = if t
                    .variable_1
                    .as_deref()
                    .is_some_and(|s| s.contains("related_pin"))
                {
                    t.lookup(clock, data)
                } else {
                    t.lookup(data, clock)
                } * unit;
                out[i] = Some(out[i].map_or(value, |old| old.max(value)));
            }
        }
        out
    }
}

fn usable(table: &Option<Table>) -> Option<&Table> {
    table
        .as_ref()
        .filter(|t| t.is_consistent() && t.index_3.len() <= 1)
}

pub(crate) fn valid_interface(cell: &Cell) -> bool {
    cell.is_macro_cell
        && cell.problems.is_empty()
        && !cell.pins.is_empty()
        && cell.area.is_finite()
        && cell.area > 0.0
}

/// Nominal launch or setup values in ns, indexed by cut and by the AIG's bit
/// order (LSB first). An untimed macro input has no required time.
#[derive(Debug, Default)]
pub(crate) struct Interfaces {
    pub timing: FxHashMap<String, Vec<Option<f64>>>,
    pub unmodeled_sram: bool,
    reversed_buses: FxHashMap<String, u32>,
    scalar_buses: FxHashMap<String, Vec<String>>,
}

impl Interfaces {
    pub fn launch_ns(&self, port: &str, bit: usize, opts: &Options) -> f64 {
        self.timing
            .get(port)
            .map_or(opts.input_delay_ns, |v| v[bit].unwrap_or(0.0))
    }

    pub fn required_ns(&self, port: &str, bit: usize, opts: &Options) -> Option<f64> {
        let period = opts.period_ns - opts.margin_ns;
        self.timing.get(port).map_or_else(
            || Some(period - opts.output_delay_ns),
            |v| v[bit].map(|setup| period - setup),
        )
    }

    pub fn orient_buses(&self, netlist: &mut NlModule) {
        if self.reversed_buses.is_empty() && self.scalar_buses.is_empty() {
            return;
        }
        let orient = |r: &mut NlRef| {
            if let NlRef::Bit(name, bit) = r
                && let Some(width) = self.reversed_buses.get(name)
            {
                *bit = width - 1 - *bit;
            }
        };
        for inst in &mut netlist.instances {
            let scalar_pins = |r: &NlRef| match r {
                NlRef::Net(name) => self.scalar_buses.get(name),
                _ => None,
            };
            if inst.conns.iter().any(|(_, r)| scalar_pins(r).is_some()) {
                let old = std::mem::take(&mut inst.conns);
                for (port, r) in old {
                    if let Some(pins) = scalar_pins(&r) {
                        let NlRef::Net(name) = r else { unreachable!() };
                        inst.conns.extend(
                            pins.iter()
                                .enumerate()
                                .map(|(i, pin)| (pin.clone(), NlRef::Bit(name.clone(), i as u32))),
                        );
                    } else {
                        inst.conns.push((port, r));
                    }
                }
            }
            for (_, r) in &mut inst.conns {
                orient(r);
            }
        }
        for (a, b) in &mut netlist.assigns {
            orient(a);
            orient(b);
        }
    }
}

/// Project the clock and macro timing to AIG levels for pre-mapping
/// restructuring, using the reference inverter delay as a stage estimate.
pub(crate) struct DepthTiming<'a> {
    pub interfaces: &'a Interfaces,
    pub options: &'a Options,
    pub stage_ns: f64,
}

impl DepthTiming<'_> {
    fn stages(&self, ns: f64) -> f64 {
        (ns / self.stage_ns).clamp(0.0, f64::from(u32::MAX / 2))
    }

    pub fn levels(&self, d: &Design) -> (Vec<u32>, Vec<u32>) {
        let g = &d.aig;
        let mut arrival = vec![0; g.num_nodes()];
        let mut required = vec![u32::MAX; g.num_nodes()];
        let mut capture = |l: Lit, ns: f64| {
            let r = &mut required[l.node() as usize];
            *r = (*r).min(self.stages(ns).floor() as u32);
        };
        for port in &d.ports {
            for (i, &l) in port.bits.iter().enumerate() {
                if port.input {
                    let ns = self.interfaces.launch_ns(&port.name, i, self.options);
                    arrival[l.node() as usize] = self.stages(ns).ceil() as u32;
                } else if let Some(ns) = self.interfaces.required_ns(&port.name, i, self.options) {
                    capture(l, ns);
                }
            }
        }
        for s in &d.states {
            if s.kind == StateKind::Flop {
                capture(s.d, self.options.period_ns - self.options.margin_ns);
            }
        }
        for n in 1..g.num_nodes() as u32 {
            if g.is_and(n) {
                arrival[n as usize] = next_arrival(g, &arrival, n);
            }
        }
        for n in (1..g.num_nodes() as u32).rev() {
            let r = required[n as usize];
            if r != u32::MAX && g.is_and(n) {
                let (a, b) = g.fanins(n);
                for l in [a, b] {
                    let bound = &mut required[l.node() as usize];
                    *bound = (*bound).min(r.saturating_sub(1));
                }
            }
        }
        (arrival, required)
    }
}

fn next_arrival(g: &Aig, arrival: &[u32], node: u32) -> u32 {
    let (a, b) = g.fanins(node);
    arrival[a.node() as usize]
        .max(arrival[b.node() as usize])
        .saturating_add(1)
}

pub(crate) fn update_arrivals(g: &Aig, arrival: &mut Vec<u32>) {
    while arrival.len() < g.num_nodes() {
        arrival.push(next_arrival(g, arrival, arrival.len() as u32));
    }
}

pub(crate) fn validate_interfaces(
    ctx: Ctx<'_>,
    design: &mut Design,
    libs: &[Library],
    timing: Option<&Options>,
) -> Result<Interfaces, JobError<SynthError>> {
    let reject = |m| fail(ctx, vec![format!("error[S0134]: {m}")], false);
    let mut result = Interfaces::default();
    if design.opaque_instances.is_empty() {
        return Ok(result);
    }
    let wanted: FxHashSet<_> = design
        .opaque_instances
        .iter()
        .map(|i| i.cell.clone())
        .collect();
    let mut models: FxHashMap<&str, MacroCell<'_>> = FxHashMap::default();
    for lib in libs {
        for cell in lib.cells.iter().filter(|c| wanted.contains(&c.name)) {
            if !valid_interface(cell) {
                return Err(reject(format!(
                    "invalid Liberty interface or area for {}: {:?}",
                    cell.name, cell.problems
                )));
            }
            if let Some(first) = models.get(cell.name.as_str()) {
                if first.raw.area != cell.area
                    || first.raw.pins.len() != cell.pins.len()
                    || cell.pins.iter().any(|p| {
                        first
                            .pins
                            .get(p.name.as_str())
                            .is_none_or(|&i| first.raw.pins[i].direction != p.direction)
                    })
                {
                    return Err(reject(format!(
                        "conflicting opaque macro interfaces for {} in supplied libraries",
                        cell.name
                    )));
                }
            } else {
                models.insert(&cell.name, MacroCell::new(cell, lib));
            }
        }
    }
    let ports: FxHashMap<_, _> = design.ports.iter().map(|p| (p.name.as_str(), p)).collect();
    for instance in &mut design.opaque_instances {
        if instance.sram.is_some() && !models.contains_key(instance.cell.as_str()) {
            if timing.is_some() {
                return Err(reject(format!(
                    "timing constraints require a Liberty view for inferred SRAM {}",
                    instance.cell
                )));
            }
            result.unmodeled_sram = true;
            continue;
        }
        let model = models.get(instance.cell.as_str()).ok_or_else(|| {
            reject(format!(
                "no Liberty interface for opaque cell {}",
                instance.cell
            ))
        })?;
        let mut mapped = Vec::with_capacity(instance.ports.len());
        let mut seen = FxHashSet::default();
        let mut tied = FxHashSet::default();
        for opaque in &instance.ports {
            let port = ports[opaque.cut.as_str()];
            let direction = if opaque.inout {
                let boundary = design
                    .ports
                    .iter()
                    .filter(|p| design.inout_ports.contains(&p.name));
                let direct = if opaque.range.is_none() {
                    boundary.clone().any(|p| p.bits.contains(&port.bits[0]))
                } else {
                    boundary.clone().any(|p| p.bits == port.bits && !p.scalar)
                };
                if !direct {
                    return Err(reject(format!(
                        "{}.{} requires a direct top-level inout net or matching full bus",
                        instance.cell, opaque.name
                    )));
                }
                Direction::Inout
            } else if port.input {
                Direction::Output
            } else {
                Direction::Input
            };
            let mut pins = Vec::with_capacity(port.bits.len());
            for (bit, &lit) in port.bits.iter().enumerate() {
                let name = opaque.range.map_or_else(
                    || opaque.name.clone(),
                    |range| {
                        let index = if range.left >= range.right {
                            range.right + bit as i64
                        } else {
                            range.right - bit as i64
                        };
                        format!("{}[{index}]", opaque.name)
                    },
                );
                let &pin = model.pins.get(name.as_str()).ok_or_else(|| {
                    reject(format!("{}.{} absent from Liberty", instance.cell, name))
                })?;
                if model.raw.pins[pin].direction != direction {
                    return Err(reject(format!(
                        "direction mismatch for {}.{}",
                        instance.cell, name
                    )));
                }
                if !seen.insert(pin) {
                    return Err(reject(format!("duplicate pin {}.{}", instance.cell, name)));
                }
                if lit.is_const() && model.is_clock(pin) {
                    tied.insert(pin);
                }
                pins.push(pin);
            }
            if opaque.range.is_some() {
                let bus = model.buses.iter().find(|b| b.name == opaque.name);
                match bus {
                    Some(b) if b.pins.iter().eq(pins.iter().rev()) => {}
                    Some(b) if b.pins == pins && !opaque.inout => {
                        result.reversed_buses.insert(opaque.cut.clone(), port.width);
                    }
                    _ if opaque.inout => {
                        return Err(reject(format!(
                            "{}.{} inout bus needs matching Liberty bit order",
                            instance.cell, opaque.name
                        )));
                    }
                    // A library may list the members as individual scalar pins
                    // without a bus or a contiguous declaration order.
                    _ => {
                        let names = pins
                            .iter()
                            .map(|&i| model.raw.pins[i].name.clone())
                            .collect();
                        result.scalar_buses.insert(opaque.cut.clone(), names);
                    }
                }
            }
            mapped.push((port, pins));
        }
        if seen.len() != model.raw.pins.len() {
            return Err(reject(format!(
                "incomplete interface for {}",
                instance.cell
            )));
        }
        instance.area = model.raw.area;
        if let Some(opts) = timing {
            let active = |clock| !tied.contains(&clock);
            for (port, pins) in mapped {
                let values = pins
                    .into_iter()
                    .map(|pin| {
                        if port.input {
                            model
                                .launch(pin, opts.clock_slew_ns, opts.output_load_pf, active)
                                .into_iter()
                                .flatten()
                                .map(|(delay, _)| delay)
                                .reduce(f64::max)
                        } else if model.has_setup(pin) {
                            model
                                .setup(pin, [opts.input_slew_ns; 2], opts.clock_slew_ns, active)
                                .into_iter()
                                .flatten()
                                .reduce(f64::max)
                        } else {
                            None
                        }
                    })
                    .collect();
                result.timing.insert(port.name.clone(), values);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustsys_fixtures::liberty::{Variant, library};

    #[test]
    fn macro_tables_supply_setup_hold_and_load_dependent_launch_in_physical_units() {
        let text = r#"library(M) {
            time_unit : "1ps";
            capacitive_load_unit (1, ff);
            lu_table_template(check) {
                variable_1 : related_pin_transition;
                variable_2 : constrained_pin_transition;
                index_1 ("10,30");
                index_2 ("100,300");
            }
            lu_table_template(load) {
                variable_1 : total_output_net_capacitance;
                index_1 ("10,20");
            }
            cell(RAM) {
                is_macro_cell : true;
                area : 100;
                pin(CLK) { direction : input; clock : true; capacitance : 8; }
                pin(D) {
                    direction : input; capacitance : 20; rise_capacitance : 40; fall_capacitance : 30;
                    timing() {
                        related_pin : CLK; timing_type : setup_rising;
                        rise_constraint(check) { values ("1,3", "11,13"); }
                        fall_constraint(scalar) { values ("-5"); }
                    }
                    timing() {
                        related_pin : CLK; timing_type : hold_falling;
                        rise_constraint(scalar) { values ("9"); }
                        fall_constraint(scalar) { values ("7"); }
                    }
                }
                pin(Q) {
                    direction : output; max_capacitance : 50;
                    timing() {
                        related_pin : CLK; timing_type : falling_edge;
                        cell_rise(load) { values ("90,110"); }
                        cell_fall(scalar) { values ("80"); }
                        rise_transition(load) { values ("10,30"); }
                        fall_transition(scalar) { values ("16"); }
                    }
                }
            }
        }"#;
        let ram = rusteda_formats::liberty::read_text(text, "ram.lib").unwrap();
        let m = MacroCell::new(&ram.cells[0], &ram);
        let (clk, data, q) = (m.pins["CLK"], m.pins["D"], m.pins["Q"]);
        let near = |observed: f64, expected: f64| {
            assert!(
                (observed - expected).abs() < 1e-10,
                "{observed} != {expected}"
            );
        };
        assert!(m.is_clock(clk) && !m.is_clock(data));
        near(m.input_caps(clk)[0], 0.008);
        let [rise, fall] = m.input_caps(data);
        near(rise, 0.04);
        near(fall, 0.03);
        let [rise, fall] = m.setup(data, [0.2; 2], 0.02, |_| true);
        near(rise.unwrap(), 0.007);
        near(fall.unwrap(), -0.005);
        let [rise, fall] = m.hold(data, [0.2; 2], 0.02);
        near(rise.unwrap(), 0.009);
        near(fall.unwrap(), 0.007);
        let [rise, fall] = m.launch(q, 0.02, 0.015, |_| true);
        let (delay, slew) = rise.unwrap();
        near(delay, 0.1);
        near(slew, 0.02);
        near(fall.unwrap().0, 0.08);
        assert_eq!(m.launch(q, 0.02, 0.015, |_| false), [None; 2]);

        let std = rusteda_formats::liberty::read_text(&library(Variant::Full), "std.lib").unwrap();
        let source = crate::Sources::Texts(vec![(
            "top.v".into(),
            "module RAM(input CLK,D,output Q); endmodule
             module top(input clk,d,output q); RAM ram(.CLK(clk),.D(d),.Q(q)); endmodule"
                .into(),
        )]);
        let mut options = Options {
            period_ns: 1.0,
            input_slew_ns: 0.2,
            clock_slew_ns: 0.02,
            output_load_pf: 0.015,
            margin_ns: 0.0,
            ..Options::default()
        };
        let libs = [std, ram];
        for (input_delay, expected) in [(0.0, 0.9), (0.25, 0.743)] {
            options.input_delay_ns = input_delay;
            let out = crate::synthesize(
                &source,
                &libs,
                &crate::SynthOptions {
                    top: Some("top".into()),
                    electrical: Some(options.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(out.report.macro_cells, 1);
            let electrical = out.report.electrical.unwrap();
            near(electrical.estimated_slack_ns, expected);
            assert!(electrical.estimated_data_rules_met);
        }
    }
}
