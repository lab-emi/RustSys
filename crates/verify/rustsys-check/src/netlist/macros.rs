// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Connect opaque ports without evaluating the cell's implementation.

#![deny(unsafe_code)]

use std::collections::{HashMap, HashSet};

use rusteda_formats::verilog::{SourceMap, ast::*};

use super::{B, MacroPin, NetModel, connections::bits, located};

pub(super) fn connections<'p>(
    sm: &SourceMap,
    model: &NetModel,
    ranges: &HashMap<String, (i64, i64)>,
    supplies: &HashSet<String>,
    inst: &Instantiation,
    cell: &Instance,
    pins: &'p [MacroPin],
    bit: &impl Fn(&NetModel, &Expr, &dyn Fn() -> String) -> Result<B, String>,
) -> Result<(Vec<&'p MacroPin>, Vec<Vec<Option<B>>>), String> {
    let at = |message| {
        located(
            sm,
            cell.span,
            format!("{} {}: {message}", inst.module.name, cell.name.name),
        )
    };
    if !cell.dims.is_empty() {
        return Err(at("macro instance arrays need to be flattened".into()));
    }
    let mut bound: Vec<Vec<Option<B>>> = pins.iter().map(|p| vec![None; p.bits.len()]).collect();
    let mut seen: Vec<Vec<bool>> = pins.iter().map(|p| vec![false; p.bits.len()]).collect();
    let mut aliases = HashMap::new();
    for (p, pin) in pins.iter().enumerate() {
        aliases.insert(pin.name.as_str(), (p, None));
        if pin.range.is_some() {
            for (i, alias) in pin.bits.iter().enumerate() {
                aliases.insert(alias.as_str(), (p, Some(i)));
            }
        }
    }
    for conn in &cell.conns {
        let PortConn::Named(name, Some(expr)) = conn else {
            return Err(at("macro needs explicit named connections".into()));
        };
        let &(pin, index) = aliases
            .get(name.name.as_str())
            .ok_or_else(|| at(format!("unknown macro port '{}'", name.name)))?;
        let (start, width) = index.map_or((0, pins[pin].bits.len()), |i| (i, 1));
        let range = start..start + width;
        if seen[pin][range.clone()].iter().any(|b| *b) {
            return Err(at(format!("duplicate macro connection '{}'", name.name)));
        }
        seen[pin][range.clone()].fill(true);
        if let Some(expr) = expr {
            let refs = bits(
                sm,
                model,
                ranges,
                supplies,
                expr,
                bit,
                &|| format!("macro port {}", name.name),
                false,
            )?;
            if refs.contains(&super::UNBOUND) {
                return Err(at(format!("unknown literal on macro port '{}'", name.name)));
            }
            if refs.len() != width {
                return Err(at(format!(
                    "macro port '{}' needs {width} bits, found {}",
                    name.name,
                    refs.len()
                )));
            }
            for (slot, wire) in bound[pin][range].iter_mut().zip(refs) {
                *slot = Some(wire);
            }
        }
    }
    let mut used = Vec::new();
    let mut values = Vec::new();
    for (pin, values_for_pin) in pins.iter().zip(bound) {
        if pin.direction == Direction::Inout && values_for_pin.iter().all(Option::is_none) {
            continue;
        }
        if !matches!(pin.direction, Direction::Input | Direction::Output) {
            return Err(at(format!(
                "bidirectional macro port '{}' has no Boolean transition model",
                pin.name
            )));
        }
        used.push(pin);
        values.push(values_for_pin);
    }
    Ok((used, values))
}
