// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Generate constructs and module instances (SYNTH-REQ-0122, SYNTH-REQ-0123, SYNTH-REQ-0140).

use std::rc::Rc;
use std::time::Instant;

use rusteda_formats::verilog::Span;
use rusteda_formats::verilog::ast::{
    self, AssignOp, Direction, Expr, GenBlock, ModuleItem, ParamKind, ParamValue, PortConn,
    StmtKind,
};

use super::module::{
    MAX_GENERATE_ITERATIONS, OpaqueBinding, Ovr, ParamValueE, PortInfo, flatten_items,
};
use super::select::{ElemSel, LvPiece, Pos};
use super::stmt::ident_expr;
use super::types::{Range, Ty};
use super::{EResult, Elaborator, ScopeId, Symbol, TVal, VarRef};
use crate::aig::Lit;
use crate::bits;

#[derive(Debug, Clone, Copy)]
pub(super) struct ArrayElement {
    pub(super) offset: u32,
    pub(super) count: u32,
}

#[derive(Debug)]
pub(super) enum Pending<'a> {
    Item(ScopeId, &'a ModuleItem),
    Connect {
        parent: ScopeId,
        child: ScopeId,
        ports: Vec<PortInfo<'a>>,
        instance: &'a ast::Instance,
        array: Option<ArrayElement>,
    },
}

#[derive(Debug)]
pub(super) struct Connections {
    assigned: Vec<Option<Option<Expr>>>,
    wildcard: bool,
}

impl<'a> Elaborator<'a> {
    pub(super) fn hierarchy_scope(
        &mut self,
        parent: ScopeId,
        path: String,
        span: Span,
    ) -> EResult<ScopeId> {
        if self.hierarchy_scopes >= self.limits.hierarchy_scopes {
            return Err(self.err("S0123", span, "hierarchy scope budget reached"));
        }
        self.hierarchy_scopes += 1;
        Ok(self.new_scope(parent, path))
    }

    // ------------------------------------------------------------- generate

    pub(crate) fn elab_gen_block(
        &mut self,
        scope: ScopeId,
        b: &'a GenBlock,
        n: u32,
        suffix: Option<i64>,
    ) -> EResult<ScopeId> {
        let base = match &b.label {
            Some(l) => l.name.clone(),
            None => format!("genblk{n}"),
        };
        let seg = match suffix {
            Some(i) => format!("{base}[{i}]"),
            None => base.clone(),
        };
        let path = self.hier_name(scope, &seg);
        let started = Instant::now();
        self.trace(format!(
            "enter generate block {path} ({} items)",
            b.items.len()
        ));
        let inner = self.hierarchy_scope(scope, path, b.span)?;
        if suffix.is_none() {
            // Named generate blocks and unnamed `genblk<n>` scopes are hierarchy objects:
            // `block.signal` must resolve from outside the block (SYNTH-REQ-0123).
            let span = b.label.as_ref().map_or(b.span, |label| label.span);
            self.declare(scope, &base, Symbol::Scope(inner), span)?;
        }
        let mut flat = Vec::new();
        flatten_items(&b.items, &mut flat);
        let mut srams = self.sram_plans(inner, &flat);
        for it in &flat {
            self.decl_item(inner, it, false, srams.as_mut())?;
        }
        let skip = self.retain_srams(inner, srams)?;
        self.items_behavior(inner, &flat, &skip)?;
        self.trace(format!(
            "leave generate block {} in {:.3} s",
            self.scopes[inner].path,
            started.elapsed().as_secs_f64()
        ));
        Ok(inner)
    }

    pub(crate) fn elab_gen_if(&mut self, scope: ScopeId, g: &'a ast::GenIf, n: u32) -> EResult<()> {
        let c = self.eval_const_int(scope, &g.cond)? != 0;
        let chosen = if c { Some(&g.then) } else { g.els.as_ref() };
        let Some(b) = chosen else { return Ok(()) };
        // `else if` chains are directly nested and share the construct number (27.5).
        if b.label.is_none() && !b.has_begin && b.items.len() == 1 {
            if let ModuleItem::GenIf(inner) = &b.items[0] {
                return self.elab_gen_if(scope, inner, n);
            }
        }
        self.elab_gen_block(scope, b, n, None)?;
        Ok(())
    }

    pub(crate) fn elab_gen_for(&mut self, scope: ScopeId, g: &'a ast::GenFor) -> EResult<()> {
        self.scopes[scope].gen_count += 1;
        let n = self.scopes[scope].gen_count;
        if !g.declares_genvar && !matches!(self.lookup(scope, &g.genvar.name), Some(Symbol::Genvar))
        {
            return Err(self.err(
                "S0123",
                g.genvar.span,
                format!("'{}' is not a genvar", g.genvar.name),
            ));
        }
        let started = Instant::now();
        let base = match &g.body.label {
            Some(label) => label.name.clone(),
            None => format!("genblk{n}"),
        };
        let container = self.hierarchy_scope(scope, self.hier_name(scope, &base), g.span)?;
        self.declare(scope, &base, Symbol::Scope(container), g.span)?;
        let mut value = self.eval_const_int(scope, &g.init)?;
        let mut iters = 0i64;
        loop {
            let tmp = self.hierarchy_scope(scope, self.scopes[scope].path.clone(), g.span)?;
            let cv = TVal::Packed(bits::constant(value as u64, 32), Ty::int());
            self.declare(
                tmp,
                &g.genvar.name,
                Symbol::Const(Rc::new(cv.clone())),
                g.genvar.span,
            )?;
            if self.eval_const_int(tmp, &g.cond)? == 0 {
                break;
            }
            iters += 1;
            if iters > MAX_GENERATE_ITERATIONS {
                return Err(self.err("S0123", g.span, "generate loop exceeds the iteration limit"));
            }
            self.elab_gen_block_with(scope, container, &base, &g.body, n, value, &g.genvar)?;
            // Next value from the step statement.
            value = match &g.step.kind {
                StmtKind::IncDec { inc, .. } => {
                    i64::from((value as i32).wrapping_add(if *inc { 1 } else { -1 }))
                }
                StmtKind::Assign { op, rhs, .. } => {
                    let r = self.eval_const_int(tmp, rhs)?;
                    match op {
                        AssignOp::Eq => r,
                        AssignOp::Compound(ast::BinOp::Add) => {
                            i64::from((value as i32).wrapping_add(r as i32))
                        }
                        AssignOp::Compound(ast::BinOp::Sub) => {
                            i64::from((value as i32).wrapping_sub(r as i32))
                        }
                        AssignOp::Compound(ast::BinOp::Mul) => {
                            i64::from((value as i32).wrapping_mul(r as i32))
                        }
                        AssignOp::Compound(ast::BinOp::Shl) => {
                            i64::from((value as i32).checked_shl(r as u32).unwrap_or(0))
                        }
                        AssignOp::Compound(ast::BinOp::Shr) => {
                            i64::from((value as u32).checked_shr(r as u32).unwrap_or(0) as i32)
                        }
                        AssignOp::Compound(ast::BinOp::Div) if r as i32 != 0 => {
                            i64::from((value as i32).wrapping_div(r as i32))
                        }
                        _ => {
                            return Err(self.err(
                                "S0123",
                                g.step.span,
                                "unsupported generate loop step",
                            ));
                        }
                    }
                }
                _ => return Err(self.err("S0123", g.step.span, "unsupported generate loop step")),
            };
        }
        if self.trace {
            self.trace(format!(
                "generate loop {base}: {iters} iterations in {:.3} s",
                started.elapsed().as_secs_f64()
            ));
        }
        Ok(())
    }

    pub(crate) fn elab_gen_block_with(
        &mut self,
        scope: ScopeId,
        container: ScopeId,
        base: &str,
        b: &'a GenBlock,
        _n: u32,
        value: i64,
        gv: &ast::Ident,
    ) -> EResult<ScopeId> {
        let path = self.hier_name(scope, &format!("{base}[{value}]"));
        let inner = self.hierarchy_scope(container, path, b.span)?;
        self.scopes[container].iterations.insert(value, inner);
        let cv = TVal::Packed(bits::constant(value as u64, 32), Ty::int());
        self.declare(inner, &gv.name, Symbol::Const(Rc::new(cv)), gv.span)?;
        let mut flat = Vec::new();
        flatten_items(&b.items, &mut flat);
        let mut srams = self.sram_plans(inner, &flat);
        for it in &flat {
            self.decl_item(inner, it, false, srams.as_mut())?;
        }
        let skip = self.retain_srams(inner, srams)?;
        self.items_behavior(inner, &flat, &skip)?;
        Ok(inner)
    }

    // ------------------------------------------------------------- instances

    pub(crate) fn elab_instance(
        &mut self,
        scope: ScopeId,
        inst: &'a ast::Instantiation,
    ) -> EResult<()> {
        let m: &'a ast::Module = *self.modules.get(&inst.module.name).ok_or_else(|| {
            self.err(
                "S0130",
                inst.module.span,
                format!("unknown module '{}'", inst.module.name),
            )
        })?;
        if m.kind == ast::UnitKind::Program {
            return Err(self.err(
                "S0103",
                inst.module.span,
                "program instances are not synthesizable",
            ));
        }
        // Parameter overrides, evaluated in the parent scope.
        // Legacy Verilog declares overridable parameters in the module body.
        // With a parameter-port list, body parameters are local instead; do
        // not add them to the ordered override positions in that case.
        let body_params = m
            .items
            .iter()
            .filter_map(|item| match item {
                ModuleItem::Param(params) if m.params.is_empty() => Some(params.iter()),
                _ => None,
            })
            .flatten();
        let param_names: Vec<(String, bool)> = m
            .params
            .iter()
            .chain(body_params)
            .filter(|p| !p.local)
            .map(|p| match &p.kind {
                ParamKind::Value { name, .. } => (name.name.clone(), false),
                ParamKind::Type { name, .. } => (name.name.clone(), true),
            })
            .collect();
        let mut ovr_vals: Vec<(String, ParamValueE)> = Vec::new();
        let mut ordered = 0usize;
        for pa in &inst.params {
            let (name, v) = match pa {
                ast::ParamAssign::Ordered(v) => {
                    let n = param_names
                        .get(ordered)
                        .ok_or_else(|| self.err("S0105", inst.span, "too many parameter values"))?;
                    ordered += 1;
                    (n.0.clone(), Some(v))
                }
                ast::ParamAssign::Named(n, v) => (n.name.clone(), v.as_ref()),
            };
            let Some(v) = v else { continue };
            let is_type = param_names.iter().find(|p| p.0 == name).map(|p| p.1);
            let val = match (v, is_type) {
                (ParamValue::Type(t), _) => ParamValueE::Type(self.resolve_type(scope, t, false)?),
                (ParamValue::Expr(e), Some(true)) => match self.cast_type_name(scope, e) {
                    Some(t) => ParamValueE::Type(t),
                    None => {
                        return Err(self.err(
                            "S0232",
                            e.span,
                            "type parameter override must be a type",
                        ));
                    }
                },
                (ParamValue::Expr(e), _) => ParamValueE::Value(self.eval_const(scope, e, None)?),
            };
            ovr_vals.push((name, val));
        }
        for i in &inst.instances {
            let ranges = i
                .dims
                .iter()
                .map(|d| self.unpacked_range(scope, d))
                .collect::<EResult<Vec<_>>>()?;
            let count = ranges
                .iter()
                .try_fold(1u32, |n, d| n.checked_mul(d.len()))
                .filter(|&n| {
                    n as usize
                        <= self
                            .limits
                            .hierarchy_scopes
                            .saturating_sub(self.hierarchy_scopes)
                })
                .ok_or_else(|| {
                    self.err(
                        "S0122",
                        i.span,
                        "instance array exceeds the hierarchy scope budget",
                    )
                })?;
            if ranges.is_empty() {
                let path = self.hier_name(scope, &i.name.name);
                let child = self.hierarchy_scope(self.unit_scope, path, i.span)?;
                let symbol = if m.kind == ast::UnitKind::Interface {
                    Symbol::Interface(child, None)
                } else {
                    Symbol::Scope(child)
                };
                self.declare(scope, &i.name.name, symbol, i.name.span)?;
                self.elab_instance_element(scope, child, m, inst, i, &ovr_vals, None)?;
            } else {
                let path = self.hier_name(scope, &i.name.name);
                let container = self.hierarchy_scope(scope, path, i.span)?;
                let symbol = if m.kind == ast::UnitKind::Interface {
                    Symbol::Interface(container, None)
                } else {
                    Symbol::Scope(container)
                };
                self.declare(scope, &i.name.name, symbol, i.name.span)?;
                self.elab_instance_array(
                    scope,
                    container,
                    m,
                    inst,
                    i,
                    &ovr_vals,
                    &ranges,
                    ArrayElement { offset: 0, count },
                )?;
            }
        }
        Ok(())
    }

    fn elab_instance_array(
        &mut self,
        parent: ScopeId,
        container: ScopeId,
        m: &'a ast::Module,
        inst: &'a ast::Instantiation,
        i: &'a ast::Instance,
        ovr_vals: &[(String, ParamValueE)],
        ranges: &[Range],
        array: ArrayElement,
    ) -> EResult<()> {
        let Some((range, remaining)) = ranges.split_first() else {
            return self.elab_instance_element(
                parent,
                container,
                m,
                inst,
                i,
                ovr_vals,
                Some(array),
            );
        };
        if ranges.len() > super::MAX_INSTANCE_DEPTH {
            return Err(self.err("S0122", i.span, "too many instance array dimensions"));
        }
        if m.kind == ast::UnitKind::Interface {
            self.scopes[container].interface_range = Some(*range);
        }
        let stride: u32 = remaining.iter().map(Range::len).product();
        for p in 0..range.len() {
            let index = range.index_at_position(p);
            let path = format!("{}[{index}]", self.scopes[container].path);
            let child = self.hierarchy_scope(self.unit_scope, path, i.span)?;
            self.scopes[container].iterations.insert(index, child);
            let offset = array.offset + (range.len() - 1 - p) * stride;
            self.elab_instance_array(
                parent,
                child,
                m,
                inst,
                i,
                ovr_vals,
                remaining,
                ArrayElement { offset, ..array },
            )?;
        }
        Ok(())
    }

    fn elab_instance_element(
        &mut self,
        parent: ScopeId,
        child: ScopeId,
        m: &'a ast::Module,
        inst: &'a ast::Instantiation,
        i: &'a ast::Instance,
        ovr_vals: &[(String, ParamValueE)],
        array: Option<ArrayElement>,
    ) -> EResult<()> {
        if self.inst_depth >= super::MAX_INSTANCE_DEPTH {
            return Err(self.err(
                "S0131",
                i.span,
                "instances nested too deeply (recursive instantiation?)",
            ));
        }
        let path = self.scopes[child].path.clone();
        let mut ovr = ovr_vals.to_vec();
        if let Some(defparams) = self.defparams.remove(&path) {
            for (name, value, _) in defparams {
                ovr.retain(|(n, _)| n != &name);
                ovr.push((name, value));
            }
        }
        let ovr = ovr.into_iter().map(|(n, v)| (n, Ovr::Val(v))).collect();
        self.inst_depth += 1;
        let started = Instant::now();
        self.trace(format!("enter instance {path} ({})", m.name.name));
        let ports = self.elab_module(child, m, ovr, Some((parent, i, array)));
        self.inst_depth -= 1;
        let ports = ports?;
        if self.trace {
            self.trace(format!(
                "leave instance {path} ({}) in {:.3} s",
                m.name.name,
                started.elapsed().as_secs_f64()
            ));
        }
        if self.opaque_cells.contains(&m.name.name) {
            self.retain_opaque(parent, child, m, inst, i, &ports)?;
        } else if ports
            .iter()
            .any(|p| p.dir == Direction::Output && p.sig.is_some())
            && m.items.iter().all(|item| match item {
                ModuleItem::Data(d) => d.decls.iter().all(|decl| decl.init.is_none()),
                ModuleItem::PortDecl(_)
                | ModuleItem::Param(_)
                | ModuleItem::Typedef(_)
                | ModuleItem::Import(_) => true,
                _ => false,
            })
        {
            return Err(self.err("S0134", i.span, format!(
                "module '{}' has only an interface; supply its opaque macro Liberty cell instead of synthesizing undriven outputs", m.name.name)));
        }
        self.pending.push(Pending::Connect {
            parent,
            child,
            ports,
            instance: i,
            array,
        });
        Ok(())
    }

    fn retain_opaque(
        &mut self,
        parent: ScopeId,
        child: ScopeId,
        m: &ast::Module,
        inst: &ast::Instantiation,
        i: &ast::Instance,
        ports: &[PortInfo<'a>],
    ) -> EResult<()> {
        if !inst.params.is_empty() || !m.params.is_empty() {
            return Err(self.err(
                "S0134",
                i.span,
                "parameterized opaque macros require a specialized fixed interface",
            ));
        }
        let names: Vec<_> = ports.iter().map(|p| p.name.as_str()).collect();
        let conns = self.port_assignments(&names, &i.conns, i.span)?;
        let mut pins = Vec::new();
        let mut total = self.opaque_pin_bits;
        for (k, p) in ports.iter().enumerate() {
            let Some(sig) = p.sig else {
                return Err(self.err(
                    "S0134",
                    p.span,
                    "opaque cells require explicit signal ports",
                ));
            };
            if p.dir == Direction::Inout {
                let Some(expr) = self.port_connection(parent, &conns, k, &p.name, i.span)? else {
                    // Omitted supply pins remain the responsibility of the physical library.
                    continue;
                };
                let pieces = self.lvalue(parent, &expr)?;
                if pieces.iter().any(|piece| !matches!(piece.var, VarRef::Sig(src) if self.inout_sigs.contains(&src))) {
                    let how = if conns.assigned[k].is_none() { "by .*" } else { "to an expression" };
                    return Err(self.err("S0134", expr.span, format!(
                        "inout port '{}' of opaque macro '{}' (instance '{}') is connected {how}; expected an enclosing inout port",
                        p.name, m.name.name, i.name.name)));
                }
            }
            let s = &self.signals[sig as usize];
            let simple = matches!(s.ty, Ty::Bit { .. })
                || matches!(&s.ty, Ty::Vector { elem, .. } if matches!(elem.as_ref(), Ty::Bit { .. }));
            if !simple || p.dir == Direction::Ref {
                return Err(self.err(
                    "S0134",
                    p.span,
                    "opaque macro ports must be scalar or one-dimensional packed nets",
                ));
            }
            let width = s.ph.len();
            total = total.saturating_add(width);
            if self.opaque_instances.len() >= self.opaque_limits.max_instances
                || total > self.opaque_limits.max_pin_bits
            {
                return Err(self.err(
                    "S0134",
                    i.span,
                    format!(
                        "opaque macro budget exceeded ({} instances / {} bits)",
                        self.opaque_limits.max_instances, self.opaque_limits.max_pin_bits
                    ),
                ));
            }
            if p.dir == Direction::Output {
                let proc = self.new_proc("opaque macro output", p.span);
                for bit in 0..width {
                    let lit = self.aig.input();
                    self.top_input_nodes.insert(lit.node());
                    self.drive(sig, bit as u32, lit, proc, p.span)?;
                }
            }
            pins.push(p.clone());
        }
        self.opaque_pin_bits = total;
        self.opaque_instances.push(OpaqueBinding {
            name: self.scopes[child].path.clone(),
            cell: m.name.name.clone(),
            pins,
            sram: None,
        });
        Ok(())
    }

    /// The connection of each port as the instance writes it: `Some(Some(e))` an expression
    /// (also `.p`), `Some(None)` an empty connection (`.p()` or an empty position), `None` not
    /// listed; and whether `.*` covers the ports that are not listed.
    pub(super) fn port_assignments(
        &self,
        ports: &[&str],
        conns: &[PortConn],
        span: Span,
    ) -> EResult<Connections> {
        let mut assigned: Vec<Option<Option<Expr>>> = vec![None; ports.len()];
        let mut wildcard = false;
        let mut pos = 0usize;
        for c in conns {
            match c {
                PortConn::Ordered(e) => {
                    if pos >= ports.len() {
                        return Err(self.err("S0132", span, "too many port connections"));
                    }
                    assigned[pos] = Some(e.clone());
                    pos += 1;
                }
                PortConn::Named(n, e) => {
                    let k = ports.iter().position(|p| *p == n.name).ok_or_else(|| {
                        self.err("S0133", n.span, format!("module has no port '{}'", n.name))
                    })?;
                    if assigned[k].is_some() {
                        return Err(self.err(
                            "S0133",
                            n.span,
                            format!("port '{}' is connected twice", n.name),
                        ));
                    }
                    assigned[k] = Some(match e {
                        Some(inner) => inner.clone(),
                        None => Some(ident_expr(n)),
                    });
                }
                PortConn::Wildcard(_) => wildcard = true,
            }
        }
        Ok(Connections { assigned, wildcard })
    }

    pub(super) fn port_connection(
        &self,
        parent: ScopeId,
        conn: &Connections,
        index: usize,
        name: &str,
        span: Span,
    ) -> EResult<Option<Expr>> {
        if let Some(e) = &conn.assigned[index] {
            return Ok(e.clone());
        }
        if !conn.wildcard {
            return Ok(None);
        }
        if self.lookup(parent, name).is_none() {
            return Err(self.err("S0133", span, format!(".* found no signal named '{name}'")));
        }
        Ok(Some(ident_expr(&ast::Ident {
            name: name.into(),
            span,
        })))
    }

    /// Drive child signal ports. Interface ports already alias the bound instance's scope.
    pub(super) fn connect(
        &mut self,
        parent: ScopeId,
        child: ScopeId,
        ports: &[PortInfo<'a>],
        conns: &[PortConn],
        span: Span,
        array: Option<ArrayElement>,
    ) -> EResult<()> {
        let names: Vec<_> = ports.iter().map(|p| p.name.as_str()).collect();
        let assignments = self.port_assignments(&names, conns, span)?;
        for (k, p) in ports.iter().enumerate() {
            let Some(sig) = p.sig else { continue };
            let conn = self.port_connection(parent, &assignments, k, &p.name, span)?;
            let sig_ty = self.signals[sig as usize].ty.clone();
            let proc = self.new_proc("port connection", span);
            match p.dir {
                Direction::Input => {
                    let v = match (&conn, p.default) {
                        (Some(e), _) => {
                            let split = if let Some(array) = array
                                && !matches!(e.kind, ast::ExprKind::UnbasedUnsized(_))
                            {
                                let width = self.expr_ty(parent, e)?.width();
                                self.array_offset(array, width, sig_ty.width(), e.span)?
                            } else {
                                None
                            };
                            if let Some(offset) = split {
                                let (bits, _) = self.eval_self(parent, e)?;
                                let width = sig_ty.width() as usize;
                                TVal::Packed(
                                    bits[offset as usize..offset as usize + width].to_vec(),
                                    sig_ty.clone(),
                                )
                            } else {
                                self.eval_assign(parent, e, &sig_ty)?
                            }
                        }
                        (None, Some(d)) => self.eval_assign(child, d, &sig_ty)?,
                        (None, None) => {
                            self.warn(
                                "S0213",
                                span,
                                format!("input port '{}' is unconnected and reads as 0", p.name),
                            );
                            let w = self.signals[sig as usize].ph.len();
                            let (_, et) = sig_ty.unpacked_dims();
                            if sig_ty.is_packed() {
                                TVal::Packed(vec![Lit::FALSE; w], sig_ty.clone())
                            } else {
                                let ew = et.width() as usize;
                                TVal::Unpacked(
                                    vec![vec![Lit::FALSE; ew]; w / ew.max(1)],
                                    sig_ty.clone(),
                                )
                            }
                        }
                    };
                    let len = sig_ty.element_count();
                    let piece = LvPiece {
                        var: VarRef::Sig(sig),
                        elem: ElemSel::Static { base: 0, len },
                        lo: Pos::Const(Some(0)),
                        width: if sig_ty.is_packed() {
                            sig_ty.width()
                        } else {
                            0
                        },
                        ty: sig_ty.clone(),
                        span,
                    };
                    self.drive_pieces(&[piece], v, proc, span)?;
                }
                Direction::Output => {
                    let Some(e) = conn else { continue };
                    let mut pieces = self.lvalue(parent, &e)?;
                    if let Some(array) = array {
                        let width = pieces.iter().map(|p| p.width).sum();
                        if let Some(offset) =
                            self.array_offset(array, width, sig_ty.width(), e.span)?
                        {
                            pieces = self.slice_array_target(pieces, offset, sig_ty.width())?;
                        }
                    }
                    let target = if pieces.len() == 1 {
                        pieces[0].ty.clone()
                    } else {
                        Ty::vec(pieces.iter().map(|p| p.width).sum(), false)
                    };
                    let v = self.read_whole(VarRef::Sig(sig));
                    let v = self.convert(v, &target, e.span)?;
                    self.drive_pieces(&pieces, v, proc, span)?;
                }
                Direction::Inout => {
                    let Some(expr) = conn else { continue };
                    self.connect_inout(parent, sig, &expr, array, proc)?;
                }
                Direction::Ref => {
                    return Err(self.err("S0602", p.span, "ref ports are not supported"));
                }
            }
        }
        Ok(())
    }

    fn array_offset(
        &self,
        array: ArrayElement,
        actual: u32,
        port: u32,
        span: Span,
    ) -> EResult<Option<u32>> {
        if port > 0 && actual == port {
            return Ok(None);
        }
        if port > 0 && port.checked_mul(array.count) == Some(actual) {
            return Ok(Some(port * array.offset));
        }
        Err(self.err("S0137", span, format!("{actual}-bit instance-array connection must match its {port}-bit port or span all {} instances", array.count)))
    }

    fn slice_array_target(
        &self,
        mut pieces: Vec<LvPiece>,
        lo: u32,
        width: u32,
    ) -> EResult<Vec<LvPiece>> {
        let mut pos = 0;
        let hi = lo + width;
        let mut out = Vec::new();
        for mut piece in pieces.drain(..).rev() {
            let end = pos + piece.width;
            let from = lo.max(pos);
            let to = hi.min(end);
            if from < to {
                let Pos::Const(Some(start)) = piece.lo else {
                    return Err(self.err(
                        "S0137",
                        piece.span,
                        "instance-array output requires a static target",
                    ));
                };
                piece.lo = Pos::Const(Some(start + from - pos));
                piece.width = to - from;
                piece.ty = Ty::vec(piece.width, false);
                out.push(piece);
            }
            pos = end;
        }
        out.reverse();
        Ok(out)
    }

    fn connect_inout(
        &mut self,
        parent: ScopeId,
        sig: super::SigId,
        expr: &Expr,
        array: Option<ArrayElement>,
        proc: super::ProcId,
    ) -> EResult<()> {
        let mut pieces = self.lvalue(parent, expr)?;
        let width = self.signals[sig as usize].elem_width;
        let actual: u32 = pieces.iter().map(|p| p.width).sum();
        if let Some(array) = array {
            if let Some(offset) = self.array_offset(array, actual, width, expr.span)? {
                pieces = self.slice_array_target(pieces, offset, width)?;
            }
        } else if actual != width {
            return Err(self.err(
                "S0602",
                expr.span,
                "inout pass-through requires equal widths",
            ));
        }
        let mut bit = 0;
        for piece in pieces.iter().rev() {
            let (VarRef::Sig(src), ElemSel::Static { base: 0, len: 1 }, Pos::Const(Some(lo))) =
                (piece.var, &piece.elem, &piece.lo)
            else {
                return Err(self.err(
                    "S0602",
                    expr.span,
                    "inout pass-through requires a static net",
                ));
            };
            if !self.inout_sigs.contains(&src)
                || self.signals[src as usize].elem_width < lo.saturating_add(piece.width)
            {
                return Err(self.err(
                    "S0602",
                    expr.span,
                    "inout pass-through requires a connection to an enclosing inout port",
                ));
            }
            for off in *lo..*lo + piece.width {
                let lit = self.signals[src as usize].ph[off as usize];
                self.drive(sig, bit, lit, proc, expr.span)?;
                bit += 1;
            }
        }
        Ok(())
    }
}
