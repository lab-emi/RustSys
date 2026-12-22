// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

use super::*;

/// Replaces oversized multi-input drivers (such as `_4` cells chosen across sequential corner
/// repair passes) with two or three minimum-sized clones when that reduces cell area while
/// satisfying all corner electrical rules.
pub(in crate::electrical) fn clone_oversized(
    net: &mut Network,
    lib: &Model<'_>,
    corners: &[Model<'_>],
    opts: &Options,
    report: &mut Report,
) -> Result<usize, JobError<String>> {
    let mut views: Vec<_> = std::iter::once(lib)
        .chain(corners)
        .map(|m| {
            let t = Timing::rules(net, m, opts);
            let limits: Vec<_> = (0..net.nodes.len())
                .map(|n| Limits::for_node(net, m, n))
                .collect();
            (
                m,
                t.load.clone(),
                limits.iter().map(|l| l.fanout_load).collect::<Vec<_>>(),
                limits,
                t,
            )
        })
        .collect();
    let snapshot_inputs: Vec<_> = net.gates.iter().map(|g| g.inputs.clone()).collect();
    let mut cloned = 0usize;
    for g in net.order.clone() {
        let gate = &net.gates[g];
        if !gate.active || gate.outputs.len() != 1 {
            continue;
        }
        let cell = gate.cell;
        let c = &lib.cells[cell];
        if !c.comb || c.family >= lib.families.len() {
            continue;
        }
        let smallest = lib.families[c.family][0];
        let small_area = lib.cells[smallest].raw.area;
        let (_, n) = gate.outputs[0];
        let node = &net.nodes[n];
        let count = node.sinks.len();
        if node.protected || node.outputs > 0 || count < 4 || 2.0 * small_area >= c.raw.area - 1e-8
        {
            continue;
        }
        let original_inputs = gate.inputs.clone();
        if original_inputs.iter().any(|&inp| inp >= views[0].1.len()) {
            continue;
        }
        let mut selected = None;
        for copies in [1usize, 2usize] {
            let total_gates = copies + 1;
            if ((total_gates as f64) * small_area) >= c.raw.area - 1e-8 {
                continue;
            }
            let width = count.div_ceil(total_gates);
            let legal = views.iter().all(|(m, loads, fanouts, limits, t)| {
                let sc = &m.cells[smallest];
                let sop = sc.outputs[0];
                let max_load = node
                    .sinks
                    .iter()
                    .map(|&(s, i)| {
                        let scell = &m.cells[net.gates[s].cell];
                        scell.input_cap(scell.inputs[i])
                    })
                    .fold(0.0_f64, f64::max)
                    * (width as f64);
                let max_fo = node
                    .sinks
                    .iter()
                    .map(|&(s, i)| {
                        let scell = &m.cells[net.gates[s].cell];
                        scell.input_fanout(scell.inputs[i])
                    })
                    .fold(0.0_f64, f64::max)
                    * (width as f64);
                let sink_slew = node
                    .sinks
                    .iter()
                    .map(|&(s, i)| {
                        let scell = &m.cells[net.gates[s].cell];
                        scell.max_slew(scell.inputs[i])
                    })
                    .fold(sc.max_slew(sop), f64::min);
                if max_load > sc.max_cap(sop) + 1e-12 || max_fo > sc.max_fanout(sop) + 1e-8 {
                    return false;
                }
                let slew = t.slew_at_load_inputs(
                    m,
                    smallest,
                    sop,
                    max_load,
                    opts.clock_slew_ns,
                    &snapshot_inputs[g],
                );
                if slew[0].max(slew[1]) > sink_slew + 1e-10 {
                    return false;
                }
                let old_c = &m.cells[cell];
                let mut changes: Vec<(usize, f64, f64)> = Vec::new();
                for (idx, &input) in original_inputs.iter().enumerate() {
                    let dc = (total_gates as f64) * sc.input_cap(sc.inputs[idx])
                        - old_c.input_cap(old_c.inputs[idx]);
                    let df = (total_gates as f64) * sc.input_fanout(sc.inputs[idx])
                        - old_c.input_fanout(old_c.inputs[idx]);
                    if let Some(x) = changes.iter_mut().find(|x| x.0 == input) {
                        x.1 += dc;
                        x.2 += df;
                    } else {
                        changes.push((input, dc, df));
                    }
                }
                changes.into_iter().all(|(input, dc, df)| {
                    if net.nodes[input].primary {
                        return true;
                    }
                    let Some((p, pin)) = net.nodes[input].driver else {
                        return false;
                    };
                    if net.nodes[input].protected {
                        return dc <= 0.0 && df <= 0.0;
                    }
                    let load = loads[input] + dc;
                    if load > limits[input].cap + 1e-12
                        || fanouts[input] + df > limits[input].fanout + 1e-8
                    {
                        return false;
                    }
                    let slew = t.slew_at_driver_inputs(
                        net,
                        m,
                        (p, net.gates[p].cell, pin),
                        load,
                        opts.clock_slew_ns,
                        &snapshot_inputs[p],
                    );
                    slew[0].max(slew[1]) <= limits[input].slew + 1e-10
                })
            });
            if legal {
                selected = Some((width, copies));
                break;
            }
        }
        let Some((width, copies)) = selected else {
            continue;
        };
        let sop = lib.cells[smallest].outputs[0];
        net.change_cell(g, smallest, lib);
        let sinks = net.nodes[n].sinks.clone();
        for chunk in sinks.chunks(width).take(copies) {
            let out = alloc_node(net);
            for &(s, pin) in chunk {
                net.gates[s].inputs[pin] = out;
            }
            net.gates.push(Gate {
                active: true,
                cell: smallest,
                inputs: original_inputs.clone(),
                outputs: vec![(sop, out)],
            });
        }
        let total_gates = copies + 1;
        for (m, loads, fanouts, _, _) in &mut views {
            let sc = &m.cells[smallest];
            let old_c = &m.cells[cell];
            for (idx, &input) in original_inputs.iter().enumerate() {
                loads[input] += (total_gates as f64) * sc.input_cap(sc.inputs[idx])
                    - old_c.input_cap(old_c.inputs[idx]);
                fanouts[input] += (total_gates as f64) * sc.input_fanout(sc.inputs[idx])
                    - old_c.input_fanout(old_c.inputs[idx]);
            }
        }
        report.rule_clones += copies;
        cloned += copies;
    }
    if cloned > 0 {
        net.rebuild(lib).map_err(JobError::Failed)?;
    }
    Ok(cloned)
}
