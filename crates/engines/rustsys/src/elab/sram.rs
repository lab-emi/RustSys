// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Bind synchronous memory templates before allocating array bits or lowering processes.

#![deny(unsafe_code)]

mod syntax;

use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};
use rusteda_formats::verilog::ast::{
    BinOp, DataDecl, Declarator, Direction, Edge, Expr, ExprKind, ModuleItem, SliceKind, TypeKind,
    UnOp,
};
use rusteda_formats::verilog::{Diagnostic, Severity, Span};

use super::module::{OpaqueBinding, PortInfo};
use super::types::{Range, Ty};
use super::{EResult, Elaborator, ScopeId, SigId, Signal, StateRec, Symbol, TVal};
use crate::aig::Lit;
use crate::bits::{self, Bv};
use crate::ingest::sv::SramUses;
use crate::sram_infer::{Kind, Macro, PinDirection, ReadPolicy};
use syntax::{Guard, Process, Write, selection_base};

pub(super) struct Plans<'a> {
    templates: FxHashMap<&'a str, Vec<Process<'a>>>,
    pending: Vec<(SigId, Vec<Process<'a>>)>,
}

impl Plans<'_> {
    pub fn defer(&mut self, name: &str, sig: SigId) {
        self.pending
            .push((sig, self.templates.remove(name).unwrap()));
    }
}

impl<'a> Elaborator<'a> {
    fn enclosing_module(&self, mut scope: ScopeId) -> Option<&str> {
        loop {
            let sc = &self.scopes[scope];
            if let Some(module) = &sc.module {
                return Some(module);
            }
            scope = sc.parent?;
        }
    }

    pub(super) fn sram_plans(&self, scope: ScopeId, items: &[&'a ModuleItem]) -> Option<Plans<'a>> {
        let (uses, _) = self.sram_config?;
        let module = self.enclosing_module(scope)?;
        let loop_vars: FxHashSet<_> = items
            .iter()
            .filter_map(|item| match item {
                ModuleItem::Data(d)
                    if d.net.is_none()
                        && !d.is_const
                        && matches!(d.ty.kind, TypeKind::Int | TypeKind::Integer)
                        && d.ty.packed.is_empty() =>
                {
                    Some(&d.decls)
                }
                _ => None,
            })
            .flatten()
            .filter(|var| var.dims.is_empty() && var.init.is_none())
            .map(|var| var.name.name.as_str())
            .collect();
        let mut templates = FxHashMap::<_, Vec<Process<'a>>>::default();
        for (index, item) in items.iter().enumerate() {
            let ModuleItem::Always(always) = item else {
                continue;
            };
            if let Some(process) = Process::parse(always, index)
                && let Some(name) = process.memory()
            {
                templates.entry(name).or_default().push(process);
            }
        }
        templates.retain(|name, procs| {
            let writes = procs.iter().map(|p| p.writes.len()).sum::<usize>();
            let reads = procs.iter().map(|p| p.reads.len()).sum::<usize>();
            reads == 1
                && writes != 0
                && procs.iter().filter(|p| !p.writes.is_empty()).count() == 1
                && procs.len() <= 2
                && uses.only_uses(module, name, 1 + reads + writes)
                && procs
                    .iter()
                    .flat_map(|p| &p.writes)
                    .all(|write| isolated_loop(write, &loop_vars, uses, module))
        });
        Some(Plans {
            templates,
            pending: Vec::new(),
        })
    }

    pub(super) fn prepare_sram(
        &mut self,
        plans: &Plans<'a>,
        data: &DataDecl,
        var: &Declarator,
        ty: &Ty,
        name: &str,
    ) -> bool {
        if data.net.is_some() || !matches!(ty, Ty::Unpacked { .. }) {
            return false;
        }
        let (dims, elem) = ty.unpacked_dims();
        let (depth, width) = (ty.element_count(), elem.width());
        let bits = u64::from(depth) * u64::from(width);
        let (_, minimum) = self.sram_config.unwrap();
        let reason = if bits < minimum || depth < 16 || width < 4 {
            format!(
                "{depth}x{width} is below the SRAM size threshold ({minimum} bits, 16 words, 4 bits/word)"
            )
        } else if var.init.is_some() {
            "array has a declaration initializer".into()
        } else if dims.len() != 1
            || dims[0].lo() != 0
            || !matches!(elem, Ty::Vector { elem, range, .. }
                if matches!(elem.as_ref(), Ty::Bit { .. }) && *range == Range::down(width))
        {
            "expected one zero-based unpacked dimension of packed words".into()
        } else if u64::from(width) * 3 > self.opaque_limits.max_pin_bits as u64 {
            "opaque macro pin-bit budget exceeded".into()
        } else if plans.templates.contains_key(var.name.name.as_str()) {
            return true;
        } else {
            "expected an isolated, single-clock synchronous read/write template".into()
        };
        self.sram_fallback(var.name.span, name, &reason);
        false
    }

    fn sram_fallback(&mut self, span: Span, name: &str, reason: &str) {
        self.diags.push(Diagnostic::new(
            Severity::Note,
            "S0146",
            span,
            format!("SRAM inference kept register synthesis for '{name}': {reason}"),
        ));
    }

    pub(super) fn retain_srams(
        &mut self,
        scope: ScopeId,
        plans: Option<Plans<'a>>,
    ) -> EResult<FxHashSet<usize>> {
        let mut skip = FxHashSet::default();
        let Some(plans) = plans else { return Ok(skip) };
        for (id, processes) in plans.pending {
            let signal = &self.signals[id as usize];
            let (depth, width, span) = (signal.n_elems, signal.elem_width, signal.span);
            let path = signal.name.clone();
            let mut binder = Binder { elab: self, scope };
            match binder.bind(&processes, &path, depth, width) {
                Ok(bound) => {
                    self.retain_sram(bound, span)?;
                    skip.extend(processes.iter().map(|p| p.item));
                }
                Err(reason) => {
                    self.sram_fallback(span, &path, reason);
                    self.materialize_signal(id)?;
                }
            }
        }
        Ok(skip)
    }

    fn retain_sram(&mut self, bound: Bound, span: Span) -> EResult<()> {
        let Bound {
            info,
            clk,
            read_guards,
            write,
            read_addr,
            dout,
            bypass,
        } = bound;
        let path = &info.instance_path;
        let en = self.conjoin(&read_guards);
        let we = self.conjoin(&write.guards);
        let mut data = vec![vec![clk], vec![en], vec![we], write.mask];
        data.push(read_addr);
        if info.kind == Kind::OneReadOneWrite {
            data.push(write.addr);
        }
        data.push(write.data);
        let proc = self.new_proc("inferred SRAM", span);
        let mut pins = Vec::with_capacity(info.pins.len());
        let mut q = Vec::with_capacity(info.width as usize);
        for (index, pin) in info.pins.iter().enumerate() {
            let direction = match pin.direction {
                PinDirection::Input => Direction::Input,
                PinDirection::Output => Direction::Output,
            };
            let ty = if pin.width == 1 {
                Ty::Bit { signed: false }
            } else {
                Ty::vec(pin.width, false)
            };
            let sig = self.new_signal(format!("{path}.{}", pin.name), ty, true, span)?;
            for bit in 0..pin.width {
                let lit = if direction == Direction::Output {
                    let lit = self.aig.input();
                    self.top_input_nodes.insert(lit.node());
                    q.push(lit);
                    lit
                } else {
                    data[index][bit as usize]
                };
                self.drive(sig, bit, lit, proc, span)?;
            }
            pins.push(PortInfo {
                name: pin.name.clone(),
                sig: Some(sig),
                dir: direction,
                default: None,
                span,
            });
        }
        self.opaque_pin_bits += info
            .pins
            .iter()
            .map(|pin| pin.width as usize)
            .sum::<usize>();
        if bypass != Bypass::None {
            let granule = info.mask_granularity as usize;
            let active = if bypass == Bypass::Masked && !info.depth.is_power_of_two() {
                let addr = &data[4];
                let limit = bits::constant(u64::from(info.depth), addr.len());
                let valid = bits::ult(&mut self.aig, addr, &limit);
                self.aig.and(we, valid)
            } else {
                we
            };
            let flags: Bv = data[3]
                .iter()
                .step_by(granule)
                .map(|&mask| {
                    if bypass == Bypass::Masked {
                        self.aig.and(active, mask)
                    } else {
                        active
                    }
                })
                .collect();
            let flags = self.sram_flops(path, "forward", en, clk, &flags, proc, span)?;
            let din = self.sram_flops(
                path,
                "forward_data",
                en,
                clk,
                data.last().unwrap(),
                proc,
                span,
            )?;
            for (i, q) in q.iter_mut().enumerate() {
                *q = self.aig.mux(flags[i / granule], din[i], *q);
            }
        }
        for (bit, lit) in q.into_iter().enumerate() {
            self.drive(dout, bit as u32, lit, proc, span)?;
        }
        self.opaque_instances.push(OpaqueBinding {
            name: path.clone(),
            cell: info.cell_name.clone(),
            pins,
            sram: Some(info),
        });
        Ok(())
    }

    fn conjoin(&mut self, terms: &[Lit]) -> Lit {
        terms
            .iter()
            .copied()
            .fold(Lit::TRUE, |a, b| self.aig.and(a, b))
    }

    fn sram_flops(
        &mut self,
        path: &str,
        role: &str,
        en: Lit,
        clk: Lit,
        data: &[Lit],
        proc: super::ProcId,
        span: Span,
    ) -> EResult<Bv> {
        let sig = self.new_signal(
            format!("{path}.{role}"),
            Ty::vec(data.len() as u32, false),
            false,
            span,
        )?;
        let mut result = Vec::with_capacity(data.len());
        for (bit, &input) in data.iter().enumerate() {
            let q = self.aig.input();
            let d = self.aig.mux(en, input, q);
            self.states.push(StateRec {
                sig,
                elem: 0,
                bit: bit as u32,
                latch: false,
                q,
                d,
                clk,
                arst: None,
                span,
            });
            self.drive(sig, bit as u32, q, proc, span)?;
            result.push(q);
        }
        Ok(result)
    }
}

fn isolated_loop(
    write: &Write<'_>,
    loop_vars: &FxHashSet<&str>,
    uses: &SramUses,
    module: &str,
) -> bool {
    let Some(lanes) = &write.lanes else {
        return true;
    };
    if let Some(header) = lanes.external_uses {
        let var = lanes.var;
        let mentions = write.part.map_or(0, |e| syntax::uses(e, var))
            + syntax::uses(write.value, var)
            + write.guards[lanes.outer_guards..]
                .iter()
                .map(|g| syntax::uses(g.expr, var))
                .sum::<usize>();
        loop_vars.contains(var) && uses.only_uses(module, var, 1 + header + mentions)
    } else {
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bypass {
    None,
    Whole,
    Masked,
}

struct Binding {
    addr: Bv,
    guards: Bv,
    data: Bv,
    mask: Bv,
    granularity: Option<u32>,
}

struct Bound {
    info: Macro,
    clk: Lit,
    read_guards: Bv,
    write: Binding,
    read_addr: Bv,
    dout: SigId,
    bypass: Bypass,
}

struct Binder<'e, 'a> {
    elab: &'e mut Elaborator<'a>,
    scope: ScopeId,
}

impl Binder<'_, '_> {
    fn bind(
        &mut self,
        processes: &[Process<'_>],
        path: &str,
        depth: u32,
        width: u32,
    ) -> Result<Bound, &'static str> {
        const PORTS: &str = "the clock, address, data, or enable did not match the SRAM interface";
        const WRITE: &str = "expected one full-word write or uniform, disjoint masked lanes";
        const POLICY: &str = "the read-during-write behavior is unsupported";

        let reader = processes.iter().find(|p| !p.reads.is_empty()).unwrap();
        let writer = processes.iter().find(|p| !p.writes.is_empty()).unwrap();
        let read = &reader.reads[0];
        let addr_width = (depth - 1).ilog2() as usize + 1;
        let read_addr = self.address(read.word.address, addr_width).ok_or(PORTS)?;
        let clk = self.clock(reader).ok_or(PORTS)?;
        if self.clock(writer) != Some(clk) {
            return Err("the read and write ports use different clocks");
        }
        let (dout, output) = self.signal(self.scope, read.target).ok_or(PORTS)?;
        if output.is_net || output.elem_width != width {
            return Err(PORTS);
        }
        let mut read_guards = self.guards(&read.guards, self.scope).ok_or(PORTS)?;
        let write = self
            .writes(&writer.writes, addr_width, width)
            .ok_or(WRITE)?;
        let kind = if reader.item == writer.item && read_addr == write.addr {
            Kind::SinglePort
        } else {
            Kind::OneReadOneWrite
        };
        let mut forward = processes.iter().flat_map(|p| &p.forwards);
        let bypass = match forward.next() {
            Some(fwd) => {
                let fwd_guards = self.guards(&fwd.guards, self.scope).ok_or(POLICY)?;
                if forward.next().is_some()
                    || kind != Kind::SinglePort
                    || fwd.target != read.target
                    || fwd_guards != write.guards
                    || self.pin_bits(fwd.value, self.scope).as_ref() != Some(&write.data)
                    || !complementary_last(&read_guards, &write.guards)
                {
                    return Err(POLICY);
                }
                read_guards.pop();
                Bypass::Whole
            }
            None if writer.writes.iter().any(|w| !w.nonblocking) => {
                if kind != Kind::SinglePort || writer.writes.iter().any(|w| w.nonblocking) {
                    return Err(POLICY);
                }
                if writer.writes.iter().all(|w| w.order < read.order) {
                    Bypass::Masked
                } else if writer.writes.iter().all(|w| w.order > read.order) {
                    Bypass::None
                } else {
                    return Err(POLICY);
                }
            }
            None => Bypass::None,
        };
        let policy = if bypass != Bypass::None {
            ReadPolicy::WriteFirst
        } else if read_guards.iter().any(|&r| write.guards.contains(&!r)) {
            ReadPolicy::NoChange
        } else {
            ReadPolicy::ReadFirst
        };
        let info = Macro::new(path.into(), kind, depth, width, write.granularity, policy);
        if self.elab.modules.contains_key(&info.cell_name) {
            return Err("the canonical SRAM cell name is already defined by the RTL");
        }
        let pins = info
            .pins
            .iter()
            .map(|pin| pin.width as usize)
            .sum::<usize>();
        let elab = &self.elab;
        if elab.opaque_instances.len() >= elab.opaque_limits.max_instances
            || pins.saturating_add(elab.opaque_pin_bits) > elab.opaque_limits.max_pin_bits
        {
            return Err("opaque macro budget exceeded");
        }
        Ok(Bound {
            info,
            clk,
            read_guards,
            write,
            read_addr,
            dout,
            bypass,
        })
    }

    fn signal(&self, scope: ScopeId, name: &str) -> Option<(SigId, &Signal)> {
        let Symbol::Signal(id) = self.elab.lookup(scope, name)? else {
            return None;
        };
        let s = &self.elab.signals[id as usize];
        let simple = matches!(s.ty, Ty::Bit { .. })
            || matches!(&s.ty, Ty::Vector { elem, .. } if matches!(elem.as_ref(), Ty::Bit { .. }));
        simple.then_some((id, s))
    }

    // Only evaluate arithmetic over integral constants. Failed matches must not execute a
    // user function, create a driver, or otherwise change the original design.
    fn constant(&mut self, e: &Expr, scope: ScopeId) -> Option<i64> {
        fn allowed(e: &Expr, elab: &Elaborator<'_>, scope: ScopeId) -> bool {
            match &e.kind {
                ExprKind::Number(n) => {
                    n.size.is_none_or(|n| n <= 64)
                        && n.digits.len() <= 64
                        && n.bits()
                            .is_ok_and(|b| b.len() <= 64 && b.into_iter().all(|b| !b.is_unknown()))
                }
                ExprKind::UnbasedUnsized('0' | '1') => true,
                ExprKind::Ident(_) => e.as_ident().is_some_and(|id| {
                    matches!(elab.lookup(scope, &id.name), Some(Symbol::Const(v))
                        if matches!(v.as_ref(), TVal::Packed(b, _) if b.len() <= 64))
                }),
                ExprKind::Unary(UnOp::Plus | UnOp::Minus, a) => allowed(a, elab, scope),
                ExprKind::Binary(
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Shl,
                    a,
                    b,
                ) => allowed(a, elab, scope) && allowed(b, elab, scope),
                _ => false,
            }
        }
        if !allowed(e, self.elab, scope) {
            return None;
        }
        self.elab.eval_const_int(scope, e).ok()
    }

    /// Bounds of a constant bit/part select, in source index order (MSB, LSB).
    fn bounds(&mut self, e: &Expr, scope: ScopeId, range: Range) -> Option<(i64, i64)> {
        match &e.kind {
            ExprKind::Index(_, index) => {
                let i = self.constant(index, scope)?;
                Some((i, i))
            }
            ExprKind::Slice {
                kind, left, right, ..
            } => {
                let a = self.constant(left, scope)?;
                let b = self.constant(right, scope)?;
                if *kind == SliceKind::Const {
                    return Some((a, b));
                }
                let size = b.checked_sub(1).filter(|&n| n >= 0)?;
                let (lo, hi) = if *kind == SliceKind::Up {
                    (a, a.checked_add(size)?)
                } else {
                    (a.checked_sub(size)?, a)
                };
                Some(if range.left >= range.right {
                    (hi, lo)
                } else {
                    (lo, hi)
                })
            }
            _ => None,
        }
    }

    fn pin_bits(&mut self, e: &Expr, scope: ScopeId) -> Option<Bv> {
        if let Some(id) = e.as_ident() {
            return Some(self.signal(scope, &id.name)?.1.ph.clone());
        }
        let id = selection_base(e)?.as_ident()?;
        let (sig, signal) = self.signal(scope, &id.name)?;
        let Ty::Vector { range, .. } = signal.ty else {
            return None;
        };
        let (hi, lo) = self.bounds(e, scope, range)?;
        let (hi, lo) = (range.offset(hi)? as usize, range.offset(lo)? as usize);
        Some(self.elab.signals[sig as usize].ph.get(lo..=hi)?.to_vec())
    }

    fn address(&mut self, e: &Expr, width: usize) -> Option<Bv> {
        let scope = self.scope;
        if let Some(value) = self.constant(e, scope) {
            return (0..(1i64 << width))
                .contains(&value)
                .then(|| bits::constant(value as u64, width));
        }
        if let Some(id) = e.as_ident()
            && self.signal(scope, &id.name)?.1.ty.is_signed()
        {
            return None;
        }
        let address = self.pin_bits(e, scope)?;
        (!address.is_empty() && address.len() <= width)
            .then(|| bits::resize(&address, width, false))
    }

    fn clock(&mut self, process: &Process<'_>) -> Option<Lit> {
        let [clk] = *self.pin_bits(&process.clock.expr, self.scope)?.as_slice() else {
            return None;
        };
        Some(if process.clock.edge == Edge::Neg {
            !clk
        } else {
            clk
        })
    }

    fn guards(&mut self, guards: &[Guard<'_>], scope: ScopeId) -> Option<Bv> {
        let mut terms = Vec::new();
        for g in guards {
            self.guard(g.expr, g.asserted, scope, &mut terms)?;
        }
        Some(terms)
    }

    fn guard(&mut self, e: &Expr, asserted: bool, scope: ScopeId, terms: &mut Bv) -> Option<()> {
        match &e.kind {
            ExprKind::Unary(UnOp::LogNot | UnOp::BitNot, a) => {
                self.guard(a, !asserted, scope, terms)
            }
            ExprKind::Binary(BinOp::LogAnd, a, b) if asserted => {
                self.guard(a, true, scope, terms)?;
                self.guard(b, true, scope, terms)
            }
            ExprKind::Binary(op @ (BinOp::Eq | BinOp::Ne), a, b) => {
                let (signal, value) = if let Some(value) = self.constant(b, scope) {
                    (a, value)
                } else {
                    (b, self.constant(a, scope)?)
                };
                if let Some(id) = signal.as_ident()
                    && self.signal(scope, &id.name)?.1.ty.is_signed()
                {
                    return None;
                }
                let [bit] = *self.pin_bits(signal, scope)?.as_slice() else {
                    return None;
                };
                if !(0..=1).contains(&value) {
                    return None;
                }
                let positive = (value == 1) == (*op == BinOp::Eq);
                terms.push(if asserted == positive { bit } else { !bit });
                Some(())
            }
            _ => {
                let [bit] = *self.pin_bits(e, scope)?.as_slice() else {
                    return None;
                };
                terms.push(if asserted { bit } else { !bit });
                Some(())
            }
        }
    }

    fn writes(&mut self, writes: &[Write<'_>], addr_width: usize, width: u32) -> Option<Binding> {
        let first = &writes[0];
        let scope = self.scope;
        let addr = self.address(first.word.address, addr_width)?;
        if let [write] = writes
            && write.part.is_none()
            && write.lanes.is_none()
        {
            let guards = self.guards(&write.guards, scope)?;
            let data = self.pin_bits(write.value, scope)?;
            return (data.len() == width as usize).then_some(Binding {
                addr,
                guards,
                data,
                mask: vec![Lit::TRUE; width as usize],
                granularity: None,
            });
        }
        let mut masked = MaskedWrite::new(width as usize);
        for write in writes {
            if self.address(write.word.address, addr_width)? != addr {
                return None;
            }
            if let Some(lanes) = &write.lanes {
                if self.constant(lanes.start, scope)? != 0
                    || lanes
                        .increment
                        .is_some_and(|step| self.constant(step, scope) != Some(1))
                    || syntax::uses(write.word.address, lanes.var) != 0
                {
                    return None;
                }
                let count = u32::try_from(self.constant(lanes.limit, scope)?).ok()?;
                if count == 0 || count > width {
                    return None;
                }
                let signed = match lanes.signed {
                    Some(signed) => signed,
                    None => self.signal(scope, lanes.var)?.1.ty.is_signed(),
                };
                let lane_scope = self
                    .elab
                    .new_scope(scope, self.elab.scopes[scope].path.clone());
                let result = (|| {
                    for i in 0..count {
                        let value =
                            TVal::Packed(bits::constant(u64::from(i), 32), Ty::vec(32, signed));
                        self.elab.scopes[lane_scope]
                            .names
                            .insert(lanes.var.into(), Symbol::Const(Rc::new(value)));
                        self.lane(&mut masked, write, width, lane_scope, lanes.outer_guards)?;
                    }
                    Some(())
                })();
                // The constant evaluator cannot introduce scopes in these selectors.
                self.elab.scopes.pop();
                result?;
            } else {
                self.lane(&mut masked, write, width, scope, 0)?;
            }
        }
        masked.finish(addr)
    }

    fn lane(
        &mut self,
        masked: &mut MaskedWrite,
        write: &Write<'_>,
        width: u32,
        scope: ScopeId,
        outer: usize,
    ) -> Option<()> {
        let (hi, lo) = self.bounds(write.part?, scope, Range::down(width))?;
        if lo < 0 || hi < lo || hi >= i64::from(width) {
            return None;
        }
        let data = self.pin_bits(write.value, scope)?;
        let mut inner = self.guards(&write.guards[outer..], scope)?;
        let lane = inner.pop()?;
        let mut guards = self.guards(&write.guards[..outer], self.scope)?;
        guards.extend(inner);
        masked.add(lo as usize, (hi - lo + 1) as usize, &data, guards, lane)
    }
}

fn complementary_last(a: &[Lit], b: &[Lit]) -> bool {
    match (a.split_last(), b.split_last()) {
        (Some((&a, ap)), Some((&b, bp))) => a == !b && ap == bp,
        _ => false,
    }
}

struct MaskedWrite {
    bits: Vec<Option<(Lit, Lit)>>,
    granule: Option<usize>,
    guards: Option<Bv>,
}

impl MaskedWrite {
    fn new(width: usize) -> Self {
        Self {
            bits: vec![None; width],
            granule: None,
            guards: None,
        }
    }

    fn add(&mut self, lo: usize, size: usize, data: &[Lit], guards: Bv, mask: Lit) -> Option<()> {
        if data.len() != size
            || !lo.is_multiple_of(size)
            || self.granule.is_some_and(|g| g != size)
            || self.guards.as_ref().is_some_and(|g| *g != guards)
        {
            return None;
        }
        self.granule = Some(size);
        self.guards = Some(guards);
        for (&bit, slot) in data.iter().zip(&mut self.bits[lo..lo + size]) {
            if slot.replace((bit, mask)).is_some() {
                return None;
            }
        }
        Some(())
    }

    fn finish(self, addr: Bv) -> Option<Binding> {
        let values = self.bits.into_iter().collect::<Option<Vec<_>>>()?;
        let (data, mask) = values.into_iter().unzip();
        Some(Binding {
            addr,
            data,
            mask,
            guards: self.guards?,
            granularity: Some(self.granule? as u32),
        })
    }
}
