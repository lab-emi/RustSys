// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Build the two transition relations independently, sharing only interface variables.

#![deny(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::PathBuf;
use std::time::Instant;

use rusteda_formats::{
    liberty::{Cell, Direction as LibDirection, Library},
    verilog::{
        Diagnostic, PpOptions, SourceMap,
        ast::{Direction, Item, ModuleItem, UnitKind},
        read_texts,
        write::ident,
    },
};
use rustsys::{
    Sources,
    aig::Lit,
    elab::{self, Design, StateKind},
    ingest::sv,
};
use rustsys_check::{
    Input,
    circ::{B, Circuit},
    liberty::Unread,
    netlist::{self, Blackboxes, MacroPin, NetModel, StructuralOptions, macro_port},
    rtl::{self, RtlModel, RtlOptions, RtlState, SumEncoding},
};

use crate::{Options, Stop, now_before};

pub(super) fn build(
    circuit: &mut Circuit,
    gold: &[(String, String)],
    gate: &str,
    libs: &[Library],
    unread: &[Unread],
    options: &Options,
    deadline: Instant,
) -> Result<(RtlModel, NetModel), Stop> {
    let mut gold_map = SourceMap::new();
    let gate_name = options.gate.display().to_string();
    let mut boxes: BTreeMap<String, Option<Vec<MacroPin>>> = options
        .blackboxes
        .iter()
        .map(|name| (name.clone(), None))
        .collect();
    for cell in libs.iter().flat_map(|lib| &lib.cells) {
        if cell.is_macro_cell || boxes.contains_key(&cell.name) {
            let shape = from_library(cell)?;
            if boxes
                .get(&cell.name)
                .and_then(Option::as_ref)
                .is_some_and(|other| other != &shape)
            {
                return Err(Stop::input(format!(
                    "conflicting opaque interfaces for {}",
                    cell.name
                )));
            }
            boxes.insert(cell.name.clone(), Some(shape));
        }
    }
    let mut include_dirs: Vec<PathBuf> = Vec::new();
    for dir in &options.include_dirs {
        if !include_dirs.contains(dir) {
            include_dirs.push(dir.clone());
        }
    }
    for path in &options.gold {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let dir = parent.to_path_buf();
            if !include_dirs.contains(&dir) {
                include_dirs.push(dir);
            }
        }
    }
    let mut defines = vec![("SYNTHESIS".into(), String::new())];
    defines.extend(options.defines.iter().cloned());
    let (mut parsed, diags) = sv::read(
        &mut gold_map,
        &Sources::Texts(gold.to_vec()),
        PpOptions {
            include_dirs,
            defines,
        },
    );
    parse_diags(&gold_map, &diags)?;
    let modules: BTreeSet<_> = parsed
        .units
        .iter()
        .flat_map(|u| &u.items)
        .filter_map(|item| match item {
            Item::Module(module) => Some(module.name.name.clone()),
            _ => None,
        })
        .collect();
    let library_cells: BTreeSet<_> = libs
        .iter()
        .flat_map(|lib| lib.cells.iter())
        .map(|cell| cell.name.as_str())
        .collect();
    let mut structural_gold = false;
    let mut macros_used = BTreeSet::new();
    for module in parsed
        .units
        .iter()
        .flat_map(|u| &u.items)
        .filter_map(|item| match item {
            Item::Module(m) => Some(m),
            _ => None,
        })
    {
        if boxes.contains_key(&module.name.name) {
            continue;
        }
        let mut pending = vec![module.items.as_slice()];
        while let Some(items) = pending.pop() {
            for item in items {
                match item {
                    ModuleItem::Instance(i) if boxes.contains_key(&i.module.name) => {
                        macros_used.insert(i.module.name.clone());
                    }
                    ModuleItem::Instance(i)
                        if !modules.contains(&i.module.name)
                            && library_cells.contains(i.module.name.as_str()) =>
                    {
                        structural_gold = true
                    }
                    ModuleItem::GenRegion(v, _) => pending.push(v),
                    ModuleItem::GenBlock(b) => pending.push(&b.items),
                    ModuleItem::GenFor(g) => pending.push(&g.body.items),
                    ModuleItem::GenIf(g) => {
                        pending.push(&g.then.items);
                        if let Some(b) = &g.els {
                            pending.push(&b.items);
                        }
                    }
                    ModuleItem::GenCase(g) => {
                        pending.extend(g.items.iter().map(|(_, b)| b.items.as_slice()))
                    }
                    _ => {}
                }
            }
        }
    }
    let mut shapes: Blackboxes = boxes
        .iter()
        .filter_map(|(name, shape)| shape.as_ref().map(|pins| (name.clone(), pins.clone())))
        .collect();
    let prefer_elaboration = macros_used.is_empty() && keeps_generated_names(gate);
    let preferred = if prefer_elaboration && !structural_gold {
        // The native lowering preserves cut points through synthesis. The
        // structural side still evaluates the emitted cells from Liberty.
        let mut elaborate = Circuit::new();
        match native(
            &mut elaborate,
            &gold_map,
            &parsed,
            options,
            &macros_used,
            &mut shapes,
        ) {
            Ok(reference) => Some((elaborate, reference)),
            Err(error @ Stop("LEC003", _)) => return Err(error),
            Err(_) => None,
        }
    } else {
        None
    };
    let reference = if structural_gold {
        let mut sm = SourceMap::new();
        let units =
            netlist::read_structural(&mut sm, &Input::Texts(gold.to_vec())).map_err(Stop::input)?;
        let mut remaining_bits = options.limits.circuit_definitions;
        for item in units.iter().flat_map(|u| &u.items) {
            if let Item::Module(module) = item
                && macros_used.contains(&module.name.name)
                && !shapes.contains_key(&module.name.name)
            {
                let pins = netlist::macro_interface(&sm, module, &mut remaining_bits)
                    .map_err(model_error)?;
                shapes.insert(module.name.name.clone(), pins);
            }
        }
        let top = structural_top(&units, options.top.as_deref(), &boxes)?;
        let model = netlist::build_with_blackboxes(
            circuit,
            &sm,
            &units,
            libs,
            &top,
            None,
            &[],
            unread,
            structural_options(&shapes, options),
        )
        .map_err(model_error)?;
        rustsys_check::netlist_reference(circuit, &model).map_err(model_error)?
    } else if let Some((elaborate, reference)) = preferred {
        *circuit = elaborate;
        reference
    } else {
        for name in macros_used.iter().filter(|name| !modules.contains(*name)) {
            let pins = shapes.get(name).ok_or_else(|| {
                Stop::input(format!(
                    "opaque cell {name} has no RTL declaration or Liberty interface"
                ))
            })?;
            let stub = stub(name, pins);
            let (mut declarations, diags) = read_texts(
                &mut gold_map,
                &[("<Liberty macro interface>", &stub)],
                PpOptions::default(),
            );
            parse_diags(&gold_map, &diags)?;
            parsed.units.append(&mut declarations);
        }
        if macros_used.is_empty() {
            let rtl_opts = RtlOptions {
                top: options.top.clone(),
                assume_full_case: options.assume_full_case,
                state_aliases: true,
                ..Default::default()
            };
            let model_opts = rtl::ModelOptions {
                proof_budget: options.limits.max_conflicts,
                max_definitions: options.limits.circuit_definitions,
                sum_encoding: if gate.split_ascii_whitespace().any(|token| {
                    token
                        .strip_prefix('_')
                        .and_then(|token| token.strip_suffix('_'))
                        .is_some_and(|number| {
                            !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())
                        })
                }) {
                    SumEncoding::Rows
                } else {
                    SumEncoding::Columns
                },
            };
            let mut independent = Circuit::new();
            match rtl::build_configured(
                &gold_map,
                &parsed.units,
                &mut independent,
                &rtl_opts,
                model_opts,
            ) {
                Ok(model) => {
                    *circuit = independent;
                    model
                }
                Err(rtl::BuildError::Undecided(message)) => return Err(Stop::limit(message)),
                // The native elaborator handles SV hierarchy that the older independent interpreter cannot lower.
                Err(rtl::BuildError::Input(_)) => native(
                    circuit,
                    &gold_map,
                    &parsed,
                    options,
                    &macros_used,
                    &mut shapes,
                )?,
            }
        } else {
            native(
                circuit,
                &gold_map,
                &parsed,
                options,
                &macros_used,
                &mut shapes,
            )?
        }
    };
    now_before(deadline)?;
    let mut gate_map = SourceMap::new();
    let gate_units =
        netlist::read_structural(&mut gate_map, &Input::Texts(vec![(gate_name, gate.into())]))
            .map_err(Stop::input)?;
    let gate_top = if options.top.is_some() {
        structural_top(&gate_units, Some(&reference.top), &boxes)?
    } else {
        let present = gate_units
            .iter()
            .flat_map(|u| &u.items)
            .any(|i| matches!(i, Item::Module(m) if m.name.name == reference.top));
        if present {
            reference.top.clone()
        } else {
            structural_top(&gate_units, None, &boxes)?
        }
    };
    let inputs = reference
        .inputs
        .iter()
        .map(|(name, vars, _)| (name.clone(), vars.clone()))
        .collect();
    let implementation = netlist::build_with_blackboxes(
        circuit,
        &gate_map,
        &gate_units,
        libs,
        &gate_top,
        Some(&inputs),
        &[],
        unread,
        structural_options(&shapes, options),
    )
    .map_err(model_error)?;
    Ok((reference, implementation))
}

/// RustSys numbers generated gate and register instances in disjoint namespaces.
fn keeps_generated_names(netlist: &str) -> bool {
    let mut comb = false;
    let mut seq = false;
    for line in netlist.lines() {
        let mut tokens = line.split_ascii_whitespace().skip(1);
        match (tokens.next(), tokens.next()) {
            (Some("g0"), Some(open)) if open.starts_with('(') => comb = true,
            (Some("r0"), Some(open)) if open.starts_with('(') => seq = true,
            _ => {}
        }
        if comb && seq {
            return true;
        }
    }
    false
}

fn parse_diags(map: &SourceMap, diagnostics: &[Diagnostic]) -> Result<(), Stop> {
    if let Some(d) = diagnostics.iter().find(|d| d.is_error()) {
        if matches!(d.code, "S0398" | "S0107") && d.message.contains("budget") {
            return Err(Stop::limit(d.render(map)));
        }
        Err(Stop::input(d.render(map)))
    } else {
        Ok(())
    }
}

fn structural_top(
    units: &[rusteda_formats::verilog::ast::SourceUnit],
    requested: Option<&str>,
    boxes: &BTreeMap<String, Option<Vec<MacroPin>>>,
) -> Result<String, Stop> {
    let modules: Vec<_> = units
        .iter()
        .flat_map(|u| &u.items)
        .filter_map(|item| match item {
            Item::Module(m) if m.kind == UnitKind::Module && !boxes.contains_key(&m.name.name) => {
                Some(m.name.name.as_str())
            }
            _ => None,
        })
        .collect();
    if let Some(top) = requested {
        if modules.contains(&top) {
            Ok(top.into())
        } else {
            Err(Stop::input(format!(
                "structural top module '{top}' is missing"
            )))
        }
    } else if let [top] = modules.as_slice() {
        Ok((*top).into())
    } else {
        Err(Stop::input(
            "use --top to select a unique structural module",
        ))
    }
}

fn native(
    circuit: &mut Circuit,
    sm: &SourceMap,
    parsed: &sv::Parsed,
    options: &Options,
    used: &BTreeSet<String>,
    shapes: &mut Blackboxes,
) -> Result<RtlModel, Stop> {
    let opts = elab::ElabOptions {
        top: options.top.clone(),
        opaque_cells: used.iter().cloned().collect(),
        assume_full_case: options.assume_full_case,
        ..Default::default()
    };
    let limits = elab::ResourceLimits {
        aig_nodes: options.limits.circuit_definitions,
        ..Default::default()
    };
    let (design, diags) = elab::elaborate_parsed(sm, parsed, &opts, limits);
    parse_diags(sm, &diags)?;
    // Undriven ports and simulation-only constructs cannot safely supply a Boolean proof.
    if let Some(d) = diags.iter().find(|d| {
        matches!(d.code, "S0101" | "S0125" | "S0213")
            || d.code == "S0120"
                && (d.message.starts_with("initial") || d.message.starts_with("final"))
    }) {
        return Err(Stop::input(d.render(sm)));
    }
    let design = design.ok_or_else(|| Stop::input("golden RTL could not be elaborated"))?;
    if design.aig.num_nodes() > options.limits.circuit_definitions {
        return Err(Stop::limit("golden AIG exceeds the circuit budget"));
    }
    from_design(circuit, design, shapes)
}

fn from_design(
    circuit: &mut Circuit,
    design: Design,
    shapes: &mut Blackboxes,
) -> Result<RtlModel, Stop> {
    if !design.inout_ports.is_empty()
        || design
            .opaque_instances
            .iter()
            .flat_map(|i| &i.ports)
            .any(|p| p.inout)
    {
        return Err(Stop::input(
            "bidirectional ports need a resolved electrical model before Boolean equivalence",
        ));
    }
    let read = |c: &mut Circuit, map: &[B], lit: Lit| {
        let b = map[lit.node() as usize];
        if lit.is_compl() { c.not(b) } else { b }
    };
    let mut mapping = vec![B::F; design.aig.num_nodes()];
    for n in 1..mapping.len() {
        mapping[n] = if design.aig.is_input(n as u32) {
            B::V(circuit.free())
        } else {
            let (a, b) = design.aig.fanins(n as u32);
            let a = read(circuit, &mapping, a);
            let b = read(circuit, &mapping, b);
            circuit.and(a, b)
        };
    }
    let mut macros = BTreeMap::new();
    for inst in &design.opaque_instances {
        let mut pins = Vec::new();
        for port in &inst.ports {
            let value = design
                .port(&port.cut)
                .ok_or_else(|| Stop::input("opaque interface cut was lost during elaboration"))?;
            macros.insert(
                port.cut.as_str(),
                macro_port(&inst.cell, &inst.name, &port.name),
            );
            let range = port.range.map(|r| (r.left, r.right));
            let bits = port.range.map_or_else(
                || vec![port.name.clone()],
                |r| {
                    (0..r.len())
                        .rev()
                        .map(|i| format!("{}[{}]", port.name, r.index_at_position(i)))
                        .collect()
                },
            );
            pins.push(MacroPin {
                name: port.name.clone(),
                direction: if value.input {
                    Direction::Output
                } else {
                    Direction::Input
                },
                range,
                bits,
            });
        }
        if let Some(previous) = shapes.get(&inst.cell) {
            for pin in &pins {
                let other = previous
                    .iter()
                    .find(|p| p.name == pin.name)
                    .ok_or_else(|| {
                        Stop::input(format!(
                            "{}.{} is missing from its comparable interface",
                            inst.cell, pin.name
                        ))
                    })?;
                if other != pin {
                    return Err(Stop::input(format!(
                        "{}.{} has inconsistent direction, width or bit order",
                        inst.cell, pin.name
                    )));
                }
            }
        } else {
            shapes.insert(inst.cell.clone(), pins);
        }
    }
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut port_order = Vec::new();
    for port in &design.ports {
        let name = macros.get(port.name.as_str()).unwrap_or(&port.name).clone();
        if port.input {
            let bits = port
                .bits
                .iter()
                .map(|&l| match read(circuit, &mapping, l) {
                    B::V(v) if circuit.is_free(v) => Ok(v),
                    _ => Err(Stop::input(
                        "invalid free input in the golden transition relation",
                    )),
                })
                .collect::<Result<Vec<_>, _>>()?;
            port_order.push((true, inputs.len()));
            inputs.push((name, bits, port.scalar));
        } else {
            let bits = port
                .bits
                .iter()
                .map(|&l| read(circuit, &mapping, l))
                .collect();
            port_order.push((false, outputs.len()));
            outputs.push((name, bits, port.scalar));
        }
    }
    let mut states = Vec::new();
    for state in &design.states {
        let B::V(q) = read(circuit, &mapping, state.q) else {
            return Err(Stop::input(
                "invalid free state in golden transition relation",
            ));
        };
        states.push(RtlState {
            name: state.name.clone(),
            latch: state.kind == StateKind::Latch,
            q,
            next: read(circuit, &mapping, state.d),
            clk: read(circuit, &mapping, state.clk),
            arst: state
                .arst
                .map(|(l, value)| (read(circuit, &mapping, l), value)),
        });
    }
    Ok(RtlModel {
        top: design.top,
        inputs,
        outputs,
        port_order,
        states,
        observations: Vec::new(),
        state_aliases: Vec::new(),
        warnings: Vec::new(),
    })
}

fn from_library(cell: &Cell) -> Result<Vec<MacroPin>, Stop> {
    let mut grouped: BTreeMap<&str, Vec<(i64, &str, LibDirection)>> = BTreeMap::new();
    let mut scalars = BTreeMap::new();
    let direction = |d| match d {
        LibDirection::Input => Direction::Input,
        LibDirection::Output => Direction::Output,
        _ => Direction::Inout,
    };
    for pin in &cell.pins {
        let name = pin.name.as_str();
        let index = name
            .strip_suffix(']')
            .and_then(|n| n.rsplit_once('['))
            .and_then(|(base, idx)| Some((base, idx.parse::<i64>().ok()?)));
        if let Some((base, i)) = index {
            grouped
                .entry(base)
                .or_default()
                .push((i, name, pin.direction));
        } else {
            scalars.insert(
                name,
                MacroPin {
                    name: name.into(),
                    direction: direction(pin.direction),
                    range: None,
                    bits: vec![name.into()],
                },
            );
        }
    }
    for (name, members) in grouped {
        let (left, _, dir) = members[0];
        let (right, _, _) = members[members.len() - 1];
        let step = if left > right { -1 } else { 1 };
        if scalars.contains_key(name)
            || members.iter().enumerate().any(|(i, (index, _, d))| {
                left.checked_add(i as i64 * step) != Some(*index) || *d != dir
            })
        {
            return Err(Stop::input(format!(
                "noncontiguous or inconsistent Liberty macro bus {}.{name}",
                cell.name
            )));
        }
        scalars.insert(
            name,
            MacroPin {
                name: name.into(),
                direction: direction(dir),
                range: Some((left, right)),
                bits: members
                    .iter()
                    .rev()
                    .map(|(_, pin, _)| (*pin).into())
                    .collect(),
            },
        );
    }
    Ok(scalars.into_values().collect())
}

fn stub(name: &str, pins: &[MacroPin]) -> String {
    let mut text = format!("module {}(\n", ident(name));
    for (index, pin) in pins.iter().enumerate() {
        let dir = match pin.direction {
            Direction::Input => "input",
            Direction::Output => "output",
            _ => "inout",
        };
        let range = pin
            .range
            .map_or(String::new(), |(l, r)| format!("[{l}:{r}] "));
        let comma = if index + 1 == pins.len() { "" } else { "," };
        let _ = writeln!(text, "{dir} wire {range}{}{comma}", ident(&pin.name));
    }
    text.push_str("); endmodule\n");
    text
}

fn model_error(message: String) -> Stop {
    if message.starts_with("warning[C0005]") {
        Stop::limit(message)
    } else {
        Stop::input(message)
    }
}

fn structural_options<'a>(shapes: &'a Blackboxes, options: &Options) -> StructuralOptions<'a> {
    StructuralOptions {
        blackboxes: shapes,
        max_definitions: options.limits.circuit_definitions,
        allow_dead_unknowns: true,
        built_in_gates: true,
    }
}
