// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! RTL use/definition analysis. Each concurrent process is a distinct driver.

#![deny(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use rusteda_formats::verilog::{
    Span,
    ast::*,
    lex::{Cursor, Raw},
    number::Bit4,
    token::Tok,
};

use super::widths::{Layout, Sizes, matched_operands};
use super::{
    BLOCKING, CASE_INCOMPLETE, CASE_OVERLAP, Findings, LATCH, LIMIT, LOOP, MULTI, NONBLOCKING,
    SENSITIVITY, TIMING, UNDRIVEN, UNUSED, WIDTH,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Bits {
    signal: usize,
    low: u32,
    high: u32,
}

impl Bits {
    fn overlaps(self, rhs: Self) -> bool {
        self.signal == rhs.signal && self.low <= rhs.high && rhs.low <= self.high
    }
}

fn union(mut a: Vec<Bits>, b: impl IntoIterator<Item = Bits>) -> Vec<Bits> {
    a.extend(b);
    a.sort_unstable();
    let mut result: Vec<Bits> = Vec::new();
    for bits in a {
        if let Some(last) = result.last_mut()
            && last.signal == bits.signal
            && bits.low <= last.high.saturating_add(1)
        {
            last.high = last.high.max(bits.high);
        } else {
            result.push(bits);
        }
    }
    result
}

fn covered(bits: Bits, known: &[Bits]) -> bool {
    known
        .iter()
        .any(|b| b.signal == bits.signal && b.low <= bits.low && b.high >= bits.high)
}

fn intersection(a: &[Bits], b: &[Bits]) -> Vec<Bits> {
    let mut x = a.iter().peekable();
    let mut y = b.iter().peekable();
    let mut out = Vec::new();
    while let (Some(&a), Some(&b)) = (x.peek().copied(), y.peek().copied()) {
        if a.overlaps(b) {
            out.push(Bits {
                signal: a.signal,
                low: a.low.max(b.low),
                high: a.high.min(b.high),
            });
        }
        if (a.signal, a.high) < (b.signal, b.high) {
            x.next();
        } else {
            y.next();
        }
    }
    out
}

struct Signal {
    name: String,
    span: Span,
    layout: Option<Layout>,
    dir: Option<Direction>,
    local: bool,
    read: Vec<Bits>,
    drives: BTreeMap<usize, (Vec<Bits>, Span)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Comb,
    Seq,
    Latch,
    Init,
}

#[derive(Clone, Default)]
struct Flow {
    definite: Vec<Bits>,
    blocking: Vec<Bits>,
    substitutions: BTreeMap<Bits, Vec<Bits>>,
}

impl Flow {
    fn merge(&mut self, other: Self) {
        self.definite = intersection(&self.definite, &other.definite);
        self.blocking = intersection(&self.blocking, &other.blocking);
        for (bits, deps) in other.substitutions {
            let entry = self.substitutions.entry(bits).or_default();
            *entry = union(std::mem::take(entry), deps);
        }
    }
}

struct Process {
    id: usize,
    mode: Mode,
    writes: Vec<Bits>,
    reads: Vec<Bits>,
}

struct Dependency {
    output: Bits,
    inputs: Vec<Bits>,
    span: Span,
}

struct Analyzer<'a, 'm> {
    findings: &'a mut Findings<'m>,
    modules: &'a BTreeMap<&'m str, &'m Module>,
    names: BTreeMap<String, usize>,
    signals: Vec<Signal>,
    sizes: Sizes,
    processes: usize,
    dependencies: Vec<Dependency>,
    edges: usize,
    roms: Vec<(usize, usize, Span)>,
    generate_iterations: usize,
}

pub(super) fn module<'a, 'm>(
    module: &'m Module,
    modules: &'a BTreeMap<&'m str, &'m Module>,
    findings: &'a mut Findings<'m>,
) {
    let mut a = Analyzer {
        findings,
        modules,
        names: BTreeMap::new(),
        signals: Vec::new(),
        sizes: Sizes::default(),
        processes: 0,
        dependencies: Vec::new(),
        edges: 0,
        roms: Vec::new(),
        generate_iterations: 0,
    };
    for parameter in &module.params {
        a.sizes.parameter(parameter, None);
    }
    if let PortList::Ansi(ports) = &module.ports {
        for p in ports {
            let interface_type = matches!(&p.ty.kind, TypeKind::Named(path) if path.scope.is_none()
                && modules.get(path.name.name.as_str()).is_some_and(|module| module.kind == UnitKind::Interface));
            if p.interface.is_none() && !interface_type {
                let layout = a.sizes.layout(&p.ty, &p.unpacked);
                a.signal(&p.name, layout, Some(p.dir), false);
            }
        }
    }
    a.scan_continuous_delays(module.span);
    a.items(&module.items);
    if module.kind == UnitKind::Interface {
        a.modport_uses(&module.items);
    }
    a.finish(module.span);
}

impl Analyzer<'_, '_> {
    fn new_process(&mut self, mode: Mode) -> Process {
        self.processes += 1;
        Process {
            id: self.processes,
            mode,
            writes: Vec::new(),
            reads: Vec::new(),
        }
    }

    fn signal(
        &mut self,
        id: &Ident,
        layout: Option<Layout>,
        direction: Option<Direction>,
        local: bool,
    ) {
        if let Some(layout) = &layout {
            self.sizes.signals.insert(id.name.clone(), layout.clone());
        } else {
            self.sizes.signals.remove(&id.name);
        }
        if !local && let Some(&existing) = self.names.get(&id.name) {
            let signal = &mut self.signals[existing];
            // Legacy Verilog may declare a port's direction and its data type separately.
            if layout.is_some() {
                signal.layout = layout;
            }
            signal.dir = direction.or(signal.dir);
            return;
        }
        let index = self.signals.len();
        self.names.insert(id.name.clone(), index);
        self.signals.push(Signal {
            name: id.name.clone(),
            span: id.span,
            layout,
            dir: direction,
            local,
            read: Vec::new(),
            drives: BTreeMap::new(),
        });
    }

    fn whole(&self, signal: usize) -> Bits {
        Bits {
            signal,
            low: 0,
            high: self.signals[signal]
                .layout
                .as_ref()
                .map_or(u32::MAX, |l| l.total().saturating_sub(1)),
        }
    }

    fn access(&self, e: &Expr) -> Option<(Bits, bool)> {
        fn select(a: &Analyzer<'_, '_>, e: &Expr) -> Option<(Bits, bool)> {
            let (base, index, range_end) = match &e.kind {
                ExprKind::Index(base, index) => (base.as_ref(), index.as_ref(), None),
                ExprKind::Slice {
                    base,
                    kind: SliceKind::Const,
                    left,
                    right,
                } => (base.as_ref(), left.as_ref(), Some(right.as_ref())),
                ExprKind::Member(base, member) => {
                    let (bits, exact) = select(a, base)?;
                    let selected = a.sizes.expr(base).and_then(|layout| {
                        layout
                            .member(&member.name)
                            .map(|(field, offset)| (field.total(), offset))
                    });
                    if let Some((width, offset)) = selected
                        && exact
                    {
                        let low = bits.low.checked_add(offset)?;
                        let high = low.checked_add(width.checked_sub(1)?)?;
                        return (high <= bits.high).then_some((Bits { low, high, ..bits }, true));
                    }
                    return Some((bits, false));
                }
                ExprKind::Slice { base, .. } => {
                    return select(a, base).map(|(bits, _)| (bits, false));
                }
                _ => {
                    let signal = *a.names.get(&e.as_ident()?.name)?;
                    return Some((a.whole(signal), true));
                }
            };
            let (bits, static_base) = select(a, base)?;
            let selected = || {
                let mut layout = a.sizes.expr(base)?;
                let unpacked = !layout.unpacked.is_empty();
                let (range, stride) = layout.select()?;
                let offset = |e| {
                    let value = a.sizes.int(e)?;
                    if unpacked {
                        range.position(value)
                    } else {
                        range.offset(value)
                    }
                };
                let first = offset(index)?;
                let last = match range_end {
                    Some(e) => offset(e)?,
                    None => first,
                };
                let low = bits.low.checked_add(first.min(last).checked_mul(stride)?)?;
                let high = bits.low.checked_add(
                    first
                        .max(last)
                        .checked_add(1)?
                        .checked_mul(stride)?
                        .checked_sub(1)?,
                )?;
                (static_base && high <= bits.high).then_some(Bits { low, high, ..bits })
            };
            Some(selected().map_or((bits, false), |b| (b, true)))
        }
        select(self, e)
    }

    fn scan_continuous_delays(&mut self, span: Span) {
        let source = self.findings.sources.snippet(span);
        let mut lexer = Cursor::new(source.into(), span.file, None);
        loop {
            let t = match lexer.next_raw() {
                Ok(Raw::Token(t)) => t,
                Ok(Raw::Directive(..)) => continue,
                _ => break,
            };
            if !matches!(t.tok, Tok::Kw("assign" | "wire" | "tri" | "wand" | "wor")) {
                continue;
            }
            let Ok(Raw::Token(mut next)) = lexer.next_raw() else {
                break;
            };
            if next.tok == Tok::Op("(") && t.tok == Tok::Kw("assign") {
                while let Ok(Raw::Token(part)) = lexer.next_raw() {
                    if part.tok == Tok::Op(")") {
                        break;
                    }
                }
                let Ok(Raw::Token(after)) = lexer.next_raw() else {
                    break;
                };
                next = after;
            }
            if next.tok == Tok::Op("#") {
                let at = Span {
                    start: span.start + next.span.start,
                    end: span.start + next.span.end,
                    ..span
                };
                self.findings.add(
                    TIMING,
                    at,
                    "delay on a synthesizable net or continuous assignment",
                );
            }
        }
    }

    fn delay_between(&mut self, from: Span, to: Span) {
        if from.file != to.file || from.end >= to.start {
            return;
        }
        let span = Span {
            file: from.file,
            start: from.end,
            end: to.start,
        };
        let text = self.findings.sources.snippet(span);
        let mut cursor = Cursor::new(text.into(), span.file, None);
        while let Ok(Raw::Token(t)) = cursor.next_raw() {
            if t.tok == Tok::Op("#") {
                let local = Span {
                    start: span.start + t.span.start,
                    end: span.start + t.span.end,
                    ..span
                };
                self.findings
                    .add(TIMING, local, "delay on a synthesizable assignment");
                break;
            }
        }
    }

    fn items(&mut self, items: &[ModuleItem]) {
        for item in items {
            match item {
                ModuleItem::PortDecl(p) => {
                    for (n, dims, _) in &p.names {
                        self.signal(n, self.sizes.layout(&p.ty, dims), Some(p.dir), false);
                    }
                }
                ModuleItem::Data(d) => {
                    for x in &d.decls {
                        self.signal(&x.name, self.sizes.layout(&d.ty, &x.dims), None, false);
                    }
                }
                ModuleItem::Param(ps) => {
                    for p in ps {
                        self.sizes.parameter(p, None);
                    }
                }
                ModuleItem::Typedef(t) => {
                    if let Some(l) = self.sizes.layout(&t.ty, &t.dims) {
                        self.sizes.types.insert(t.name.name.clone(), l);
                    }
                }
                ModuleItem::GenRegion(inner, _) => self.declare_region(inner),
                _ => {}
            }
        }
        for item in items {
            self.item(item);
        }
    }

    fn declare_region(&mut self, items: &[ModuleItem]) {
        for item in items {
            match item {
                ModuleItem::Data(d) => {
                    for x in &d.decls {
                        self.signal(&x.name, self.sizes.layout(&d.ty, &x.dims), None, false);
                    }
                }
                ModuleItem::Param(ps) => {
                    for p in ps {
                        self.sizes.parameter(p, None);
                    }
                }
                ModuleItem::Typedef(t) => {
                    if let Some(l) = self.sizes.layout(&t.ty, &t.dims) {
                        self.sizes.types.insert(t.name.name.clone(), l);
                    }
                }
                ModuleItem::GenRegion(inner, _) => self.declare_region(inner),
                _ => {}
            }
        }
    }

    fn generate(&mut self, items: &[ModuleItem], value: Option<(&Ident, i64)>) {
        let old_names = self.names.clone();
        let old_sizes = self.sizes.clone();
        if let Some((id, i)) = value {
            self.sizes.constants.insert(id.name.clone(), i);
        }
        // Scope-local declarations may hide a signal from the enclosing generate scope.
        for item in items {
            if let ModuleItem::Data(d) = item {
                for x in &d.decls {
                    self.names.remove(&x.name.name);
                }
            }
        }
        self.items(items);
        self.names = old_names;
        self.sizes = old_sizes;
    }

    fn modport_uses(&mut self, items: &[ModuleItem]) {
        for item in items {
            if let ModuleItem::Modport(ports) = item {
                for (direction, id) in ports.iter().flat_map(|port| &port.ports) {
                    let Some(&signal) = self.names.get(&id.name) else {
                        continue;
                    };
                    let bits = self.whole(signal);
                    if matches!(direction, Direction::Input | Direction::Inout) {
                        self.signals[signal].read.push(bits);
                    }
                    if matches!(direction, Direction::Output | Direction::Inout) {
                        // A client of the interface is allowed to supply this signal.
                        self.signals[signal].dir = Some(Direction::Inout);
                    }
                }
            }
        }
    }

    fn generate_for(&mut self, g: &GenFor) {
        let Some(mut value) = self.sizes.int(&g.init) else {
            self.generate(&g.body.items, None);
            return;
        };
        let old = self.sizes.constants.get(&g.genvar.name).copied();
        loop {
            self.sizes.constants.insert(g.genvar.name.clone(), value);
            let condition = self.sizes.int(&g.cond);
            if condition == Some(0) {
                break;
            }
            if self.generate_iterations >= self.findings.options.limits.generate_iterations {
                self.findings
                    .add(LIMIT, g.span, "lint generate-iteration budget reached");
                break;
            }
            self.generate_iterations += 1;
            self.generate(&g.body.items, Some((&g.genvar, value)));
            if condition.is_none() {
                break;
            }
            let next = match &g.step.kind {
                StmtKind::IncDec { inc, .. } => value.checked_add(if *inc { 1 } else { -1 }),
                StmtKind::Assign { op, rhs, .. } => self.sizes.int(rhs).and_then(|next| match op {
                    AssignOp::Eq => Some(next),
                    AssignOp::Compound(BinOp::Add) => value.checked_add(next),
                    AssignOp::Compound(BinOp::Sub) => value.checked_sub(next),
                    AssignOp::Compound(BinOp::Mul) => value.checked_mul(next),
                    _ => None,
                }),
                _ => None,
            };
            let Some(next) = next else {
                break;
            };
            if next == value {
                self.findings
                    .add(LIMIT, g.span, "generate step does not advance its index");
                break;
            }
            value = next;
        }
        if let Some(old) = old {
            self.sizes.constants.insert(g.genvar.name.clone(), old);
        } else {
            self.sizes.constants.remove(&g.genvar.name);
        }
    }

    fn item(&mut self, item: &ModuleItem) {
        match item {
            ModuleItem::Assign(assignments) => {
                for a in assignments {
                    let mut proc = self.new_process(Mode::Comb);
                    self.assignment(
                        &mut proc,
                        &mut Flow::default(),
                        &a.lhs,
                        &a.rhs,
                        false,
                        false,
                        a.span,
                        &[],
                    );
                }
            }
            ModuleItem::Data(d) => {
                for x in &d.decls {
                    if let Some(init) = &x.init {
                        let mut proc = self.new_process(if d.net.is_some() {
                            Mode::Comb
                        } else {
                            Mode::Init
                        });
                        let lhs = Expr::new(
                            ExprKind::Ident(Path {
                                scope: None,
                                name: x.name.clone(),
                            }),
                            x.name.span,
                        );
                        self.assignment(
                            &mut proc,
                            &mut Flow::default(),
                            &lhs,
                            init,
                            false,
                            false,
                            x.name.span,
                            &[],
                        );
                    }
                }
            }
            ModuleItem::Gate(gates) => {
                for g in gates {
                    if g.terms.len() < 2 {
                        continue;
                    }
                    let mut proc = self.new_process(Mode::Comb);
                    let split = if matches!(g.kind, GateKind::Buf | GateKind::Not) {
                        g.terms.len() - 1
                    } else {
                        1
                    };
                    let inputs = g.terms[split..]
                        .iter()
                        .flat_map(|e| self.read(&mut proc, e))
                        .collect::<Vec<_>>();
                    for out in &g.terms[..split] {
                        let writes = self.targets(&mut proc, out);
                        self.record(
                            &mut proc,
                            &mut Flow::default(),
                            &writes,
                            &inputs,
                            false,
                            g.span,
                        );
                    }
                }
            }
            ModuleItem::Always(always) => self.always(always),
            ModuleItem::Initial(stmt) => self.initial(stmt),
            ModuleItem::Final(stmt) => self.findings.add(
                TIMING,
                stmt.span,
                "final procedure is outside synthesizable RTL",
            ),
            ModuleItem::Instance(i) => self.instance(i),
            ModuleItem::GenRegion(v, _) => {
                for item in v {
                    self.item(item);
                }
            }
            ModuleItem::GenBlock(b) => self.generate(&b.items, None),
            ModuleItem::GenIf(g) => match self.sizes.int(&g.cond) {
                Some(0) => {
                    if let Some(b) = &g.els {
                        self.generate(&b.items, None);
                    }
                }
                _ => self.generate(&g.then.items, None),
            },
            ModuleItem::GenFor(g) => self.generate_for(g),
            ModuleItem::GenCase(g) => {
                let value = self.sizes.int(&g.expr);
                let chosen = g
                    .items
                    .iter()
                    .find(|(labels, _)| {
                        labels
                            .iter()
                            .any(|e| value.is_some() && self.sizes.int(e) == value)
                    })
                    .or_else(|| g.items.iter().find(|(labels, _)| labels.is_empty()));
                if let Some((_, block)) = chosen {
                    self.generate(&block.items, None);
                }
            }
            _ => {}
        }
    }

    fn always(&mut self, a: &Always) {
        let (body, timing) = match &a.body.kind {
            StmtKind::Timed { ctrl, body } if !matches!(ctrl, TimingCtrl::Delay) => {
                (body.as_ref(), Some(ctrl))
            }
            _ => (&a.body, None),
        };
        let events = match timing {
            Some(TimingCtrl::Events(e)) => e.as_slice(),
            _ => &[],
        };
        let mode = if a.kind == AlwaysKind::Ff || events.iter().any(|e| e.edge != Edge::Any) {
            Mode::Seq
        } else if a.kind == AlwaysKind::Latch {
            Mode::Latch
        } else {
            Mode::Comb
        };
        let mut proc = self.new_process(mode);
        let mut watched = Vec::new();
        for event in events {
            let reads = self.read(&mut proc, &event.expr);
            watched = union(watched, reads);
            if let Some(iff) = &event.iff {
                self.read(&mut proc, iff);
            }
        }
        proc.reads.clear();
        let mut flow = Flow::default();
        self.statement(&mut proc, body, &mut flow, &[], 0);
        if mode == Mode::Comb {
            for write in &proc.writes {
                let s = &self.signals[write.signal];
                if !s.local && !covered(*write, &flow.definite) {
                    self.findings.add(
                        LATCH,
                        a.span,
                        format!("'{}' retains its value on some paths", s.name),
                    );
                }
            }
            if !events.is_empty() {
                let internal = union(Vec::new(), proc.writes.iter().copied());
                for read in proc.reads {
                    let s = &self.signals[read.signal];
                    if !s.local && !covered(read, &watched) && !covered(read, &internal) {
                        self.findings.add(
                            SENSITIVITY,
                            a.span,
                            format!("'{}' is read but missing from the sensitivity list", s.name),
                        );
                    }
                }
            }
        }
    }

    fn initial(&mut self, stmt: &Stmt) {
        let mut proc = self.new_process(Mode::Init);
        self.statement(&mut proc, stmt, &mut Flow::default(), &[], 0);
        let mut targets = Vec::new();
        if !self.rom_body(stmt, &mut targets) || targets.is_empty() {
            self.findings.add(
                TIMING,
                stmt.span,
                "initial procedure does not initialize a constant ROM",
            );
            return;
        }
        self.roms.extend(
            targets
                .into_iter()
                .map(|signal| (signal, proc.id, stmt.span)),
        );
    }

    fn rom_body(&mut self, stmt: &Stmt, targets: &mut Vec<usize>) -> bool {
        let (target, call) = match &stmt.kind {
            StmtKind::Block { decls, stmts, .. } if decls.is_empty() => {
                return stmts.iter().all(|s| self.rom_body(s, targets));
            }
            StmtKind::Call(Expr {
                kind: ExprKind::SysCall { name, args },
                ..
            }) if matches!(name.as_str(), "$readmemh" | "$readmemb")
                && matches!(args.first().map(|e| &e.kind), Some(ExprKind::Str(_))) =>
            {
                (args.get(1), true)
            }
            StmtKind::Assign {
                lhs,
                rhs,
                nonblocking: false,
                op: AssignOp::Eq,
            } if self.sizes.int(rhs).is_some() && matches!(lhs.kind, ExprKind::Index(..)) => {
                (Some(lhs), false)
            }
            _ => return false,
        };
        if let Some((bits, true)) = target.and_then(|e| self.access(e))
            && self.signals[bits.signal]
                .layout
                .as_ref()
                .is_some_and(|l| !l.unpacked.is_empty())
        {
            targets.push(bits.signal);
            if call {
                // A ROM loader writes its array, and the reads are in the design's logic.
                let whole = self.whole(bits.signal);
                let id = self.processes;
                self.signals[bits.signal]
                    .drives
                    .insert(id, (vec![whole], stmt.span));
            }
            true
        } else {
            false
        }
    }

    fn statement(
        &mut self,
        proc: &mut Process,
        stmt: &Stmt,
        flow: &mut Flow,
        guards: &[Bits],
        depth: usize,
    ) {
        if depth >= 256 {
            self.findings
                .add(LIMIT, stmt.span, "lint statement nesting budget reached");
            return;
        }
        let depth = depth + 1;
        match &stmt.kind {
            StmtKind::Block { decls, stmts, .. } => {
                let saved = (!decls.is_empty()).then(|| (self.names.clone(), self.sizes.clone()));
                for decl in decls {
                    if let BlockDecl::Data(d) = decl {
                        for x in &d.decls {
                            self.signal(&x.name, self.sizes.layout(&d.ty, &x.dims), None, true);
                            if let Some(init) = &x.init {
                                let lhs = Expr::new(
                                    ExprKind::Ident(Path {
                                        scope: None,
                                        name: x.name.clone(),
                                    }),
                                    x.name.span,
                                );
                                self.assignment(
                                    proc, flow, &lhs, init, false, false, stmt.span, guards,
                                );
                            }
                        }
                    }
                }
                for s in stmts {
                    self.statement(proc, s, flow, guards, depth);
                }
                if let Some((names, sizes)) = saved {
                    self.names = names;
                    self.sizes = sizes;
                }
            }
            StmtKind::Assign {
                lhs,
                op,
                rhs,
                nonblocking,
            } => {
                self.delay_between(lhs.span, rhs.span);
                self.assignment(
                    proc,
                    flow,
                    lhs,
                    rhs,
                    *nonblocking,
                    *op != AssignOp::Eq,
                    stmt.span,
                    guards,
                );
            }
            StmtKind::IncDec { target, .. } => {
                self.assignment(proc, flow, target, target, false, false, stmt.span, guards)
            }
            StmtKind::If {
                cond, then, els, ..
            } => {
                let guards = union(guards.to_vec(), self.read(proc, cond));
                if let Some(value) = self.sizes.int(cond) {
                    if let Some(body) = if value != 0 { Some(then) } else { els.as_ref() } {
                        self.statement(proc, body, flow, &guards, depth);
                    }
                } else {
                    let mut other = flow.clone();
                    self.statement(proc, then, flow, &guards, depth);
                    if let Some(body) = els {
                        self.statement(proc, body, &mut other, &guards, depth);
                    }
                    flow.merge(other);
                }
            }
            StmtKind::Case {
                kind,
                inside,
                expr,
                items,
                ..
            } => {
                let complete = self.cases(*kind, *inside, expr, items, stmt.span);
                let guards = union(guards.to_vec(), self.read(proc, expr));
                let mut paths = (!complete).then(|| flow.clone());
                for item in items {
                    let mut branch = flow.clone();
                    let guards = union(
                        guards.clone(),
                        item.labels.iter().flat_map(|label| self.read(proc, label)),
                    );
                    self.statement(proc, &item.body, &mut branch, &guards, depth);
                    if let Some(paths) = &mut paths {
                        paths.merge(branch);
                    } else {
                        paths = Some(branch);
                    }
                }
                if let Some(paths) = paths {
                    *flow = paths;
                }
            }
            StmtKind::Timed { ctrl, body } => {
                self.findings.add(
                    TIMING,
                    stmt.span,
                    "procedural timing control in synthesizable RTL",
                );
                if let TimingCtrl::Events(events) = ctrl {
                    for event in events {
                        self.read(proc, &event.expr);
                    }
                }
                self.statement(proc, body, flow, guards, depth);
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                let (names, sizes) = (self.names.clone(), self.sizes.clone());
                for init in init {
                    if let Some(ty) = &init.ty
                        && let Some(name) = init.lhs.as_ident()
                    {
                        self.signal(name, self.sizes.layout(ty, &[]), None, true);
                    }
                    self.assignment(
                        proc, flow, &init.lhs, &init.rhs, false, false, stmt.span, guards,
                    );
                }
                let guards = union(
                    guards.to_vec(),
                    cond.iter().flat_map(|e| self.read(proc, e)),
                );
                let mut body_flow = flow.clone();
                self.statement(proc, body, &mut body_flow, &guards, depth);
                for s in step {
                    self.statement(proc, s, &mut body_flow, &guards, depth);
                }
                self.names = names;
                self.sizes = sizes;
            }
            StmtKind::DoWhile { body, cond } => {
                self.statement(proc, body, flow, guards, depth);
                self.read(proc, cond);
            }
            StmtKind::While { cond, body }
            | StmtKind::Foreach {
                array: cond, body, ..
            }
            | StmtKind::Repeat { count: cond, body } => {
                let guards = union(guards.to_vec(), self.read(proc, cond));
                if matches!(stmt.kind, StmtKind::Repeat { .. })
                    && self.sizes.int(cond).is_some_and(|n| n > 0)
                {
                    self.statement(proc, body, flow, &guards, depth);
                } else {
                    self.statement(proc, body, &mut flow.clone(), &guards, depth);
                }
            }
            StmtKind::Forever(body) => self.statement(proc, body, flow, guards, depth),
            StmtKind::Call(Expr {
                kind: ExprKind::SysCall { name, .. },
                ..
            }) if matches!(name.as_str(), "$readmemh" | "$readmemb") => {}
            StmtKind::Call(e) | StmtKind::Return(Some(e)) => {
                self.read(proc, e);
            }
            _ => {}
        }
    }

    fn assignment(
        &mut self,
        proc: &mut Process,
        flow: &mut Flow,
        lhs: &Expr,
        rhs: &Expr,
        nonblocking: bool,
        compound: bool,
        span: Span,
        guards: &[Bits],
    ) {
        let writes = self.targets(proc, lhs);
        let mut inputs = self.read(proc, rhs);
        if compound {
            inputs.extend(self.read(proc, lhs));
        }
        inputs.extend_from_slice(guards);
        self.compare_width(lhs, rhs, false);
        if proc.mode == Mode::Seq
            && !nonblocking
            && writes.iter().any(|(b, _)| !self.signals[b.signal].local)
        {
            self.findings.add(
                BLOCKING,
                span,
                "clocked process uses a blocking assignment to state",
            );
        }
        if proc.mode == Mode::Comb && nonblocking {
            self.findings.add(
                NONBLOCKING,
                span,
                "combinational process uses a nonblocking assignment",
            );
        }
        self.record(proc, flow, &writes, &inputs, nonblocking, span);
    }

    fn compare_width(&mut self, target: &Expr, expr: &Expr, port: bool) {
        let Some(width) = self.sizes.expr(target).map(|l| l.width()) else {
            return;
        };
        self.width(width, expr, port);
    }

    fn width(&mut self, expected: u32, expr: &Expr, port: bool) {
        let Some(actual) = self.sizes.effective_width(expr, expected) else {
            return;
        };
        if actual > expected || port && actual != expected {
            let message = if port {
                format!("{actual}-bit connection to a {expected}-bit port")
            } else {
                format!("{actual}-bit expression is truncated to {expected} bits")
            };
            self.findings.add(WIDTH, expr.span, message);
        }
    }

    fn read(&mut self, proc: &mut Process, e: &Expr) -> Vec<Bits> {
        let mut results = Vec::new();
        let mut pending = vec![e];
        while let Some(e) = pending.pop() {
            if let Some((bits, _)) = self.access(e) {
                let s = &mut self.signals[bits.signal];
                s.read.push(bits);
                proc.reads.push(bits);
                results.push(bits);
                selectors(e, &mut pending);
                continue;
            }
            match &e.kind {
                ExprKind::Binary(op, a, b) => {
                    if matched_operands(*op) {
                        let wa = self.sizes.expr(a).map(|l| l.width());
                        let wb = self.sizes.expr(b).map(|l| l.width());
                        if let (Some(x), Some(y)) = (wa, wb) {
                            let x = self.sizes.effective_width(a, y).unwrap_or(x);
                            let y = self.sizes.effective_width(b, wa.unwrap_or(x)).unwrap_or(y);
                            if x != y {
                                self.findings.add(
                                    WIDTH,
                                    e.span,
                                    format!("operator combines {x}-bit and {y}-bit operands"),
                                );
                            }
                        }
                    }
                    pending.extend([a.as_ref(), b.as_ref()]);
                }
                ExprKind::Unary(_, a) | ExprKind::Member(a, _) | ExprKind::Cast { expr: a, .. } => {
                    pending.push(a)
                }
                ExprKind::Index(a, b) | ExprKind::Range(a, b) => {
                    pending.extend([a.as_ref(), b.as_ref()])
                }
                ExprKind::Cond(a, b, c)
                | ExprKind::Slice {
                    base: a,
                    left: b,
                    right: c,
                    ..
                } => pending.extend([a.as_ref(), b.as_ref(), c.as_ref()]),
                ExprKind::Concat(items) | ExprKind::SysCall { args: items, .. } => {
                    pending.extend(items)
                }
                ExprKind::Inside(a, items) | ExprKind::Repl(a, items) => {
                    pending.push(a);
                    pending.extend(items);
                }
                ExprKind::Call { args, .. } => {
                    pending.extend(args.iter().filter_map(|arg| match arg {
                        Arg::Positional(e) | Arg::Named(_, e) => e.as_ref(),
                    }))
                }
                ExprKind::Pattern { repl, items, .. } => {
                    pending.extend(repl.iter().map(Box::as_ref));
                    pending.extend(items.iter().map(|item| match item {
                        PatternItem::Positional(e) | PatternItem::Keyed(_, e) => e,
                    }));
                }
                _ => {}
            }
        }
        union(Vec::new(), results)
    }

    fn targets(&mut self, proc: &mut Process, expr: &Expr) -> Vec<(Bits, bool)> {
        let mut out = Vec::new();
        let mut pending = vec![expr];
        while let Some(e) = pending.pop() {
            if let ExprKind::Concat(items) = &e.kind {
                pending.extend(items);
            } else if let Some(bits) = self.access(e) {
                let mut indices = Vec::new();
                selectors(e, &mut indices);
                for index in indices {
                    self.read(proc, index);
                }
                out.push(bits);
            }
        }
        out
    }

    fn record(
        &mut self,
        proc: &mut Process,
        flow: &mut Flow,
        writes: &[(Bits, bool)],
        inputs: &[Bits],
        nonblocking: bool,
        span: Span,
    ) {
        let mut reads = Vec::new();
        for &input in inputs {
            if !covered(input, &flow.blocking) {
                reads.push(input);
            }
            for (prev, deps) in &flow.substitutions {
                if prev.overlaps(input) {
                    reads.extend_from_slice(deps);
                }
            }
        }
        let reads = union(Vec::new(), reads);
        for &(write, exact) in writes {
            proc.writes.push(write);
            let entry = self.signals[write.signal]
                .drives
                .entry(proc.id)
                .or_insert_with(|| (Vec::new(), span));
            entry.0.push(write);
            if proc.mode == Mode::Comb && !self.findings.limited {
                self.edges = self.edges.saturating_add(reads.len());
                if self.edges > self.findings.options.limits.dependency_edges {
                    self.findings.limited = true;
                    self.findings
                        .add(LIMIT, span, "lint combinational dependency budget reached");
                } else {
                    self.dependencies.push(Dependency {
                        output: write,
                        inputs: reads.clone(),
                        span,
                    });
                }
            }
            if exact {
                flow.definite = union(std::mem::take(&mut flow.definite), [write]);
                if !nonblocking {
                    flow.blocking = union(std::mem::take(&mut flow.blocking), [write]);
                    flow.substitutions
                        .retain(|previous, _| !covered(*previous, &[write]));
                    flow.substitutions.insert(write, reads.clone());
                }
            }
        }
    }

    fn cases(
        &mut self,
        kind: CaseKind,
        inside: bool,
        selector: &Expr,
        items: &[CaseItem],
        span: Span,
    ) -> bool {
        let mut defaults = 0;
        let size = self
            .sizes
            .expr(selector)
            .map(|layout| layout.width())
            .filter(|w| (1..=64).contains(w));
        let mut patterns: Vec<(usize, CasePattern)> = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if item.labels.is_empty() {
                defaults += 1;
                if defaults > 1 {
                    self.findings.add(
                        CASE_OVERLAP,
                        item.body.span,
                        "case has more than one default item",
                    );
                }
            }
            for label in &item.labels {
                if let Some(size) = size
                    && let Some(pattern) =
                        CasePattern::from_expr(label, size, kind, inside, &self.sizes)
                {
                    if patterns.len() >= 4096 {
                        self.findings
                            .add(LIMIT, span, "lint case pattern budget reached");
                        return defaults > 0;
                    }
                    if patterns
                        .iter()
                        .any(|(i, previous)| *i != index && previous.overlaps(pattern))
                    {
                        self.findings.add(
                            CASE_OVERLAP,
                            label.span,
                            "case item overlaps an earlier item",
                        );
                    }
                    patterns.push((index, pattern));
                }
            }
        }
        let complete = defaults > 0
            || patterns.iter().any(|(_, p)| p.care == 0)
            || size.is_some_and(|w| {
                w <= 12
                    && (0..1u64 << w).all(|value| patterns.iter().any(|(_, p)| p.matches(value)))
            });
        if !complete {
            self.findings.add(
                CASE_INCOMPLETE,
                span,
                "case does not cover every selector value and has no default",
            );
        }
        complete
    }

    fn instance(&mut self, inst: &Instantiation) {
        let module = self.modules.get(inst.module.name.as_str()).copied();
        let pins = module.map(|m| instance_ports(m, &inst.params, &self.sizes));
        for cell in &inst.instances {
            let mut proc = self.new_process(Mode::Latch);
            let mut position = 0;
            let mut named = BTreeSet::new();
            let mut wildcard = false;
            for conn in &cell.conns {
                let (pin, expr) = match conn {
                    PortConn::Ordered(expr) => {
                        let pin = pins.as_ref().and_then(|pins| pins.get(position));
                        position += 1;
                        (pin, expr.clone())
                    }
                    PortConn::Named(name, expr) => {
                        let pin = pins
                            .as_ref()
                            .and_then(|pins| pins.iter().find(|p| p.0 == name.name));
                        named.insert(name.name.as_str());
                        (
                            pin,
                            expr.clone().unwrap_or_else(|| {
                                Some(Expr::new(
                                    ExprKind::Ident(Path {
                                        scope: None,
                                        name: name.clone(),
                                    }),
                                    name.span,
                                ))
                            }),
                        )
                    }
                    PortConn::Wildcard(_) => {
                        wildcard = true;
                        continue;
                    }
                };
                if let Some(expr) = expr {
                    self.connection(&mut proc, pin, &expr, &cell.dims);
                }
            }
            if wildcard && let Some(pins) = &pins {
                for pin in pins.iter().filter(|pin| !named.contains(pin.0)) {
                    let expr = Expr::new(
                        ExprKind::Ident(Path {
                            scope: None,
                            name: Ident {
                                name: pin.0.into(),
                                span: cell.span,
                            },
                        }),
                        cell.span,
                    );
                    self.connection(&mut proc, Some(pin), &expr, &cell.dims);
                }
            }
        }
    }

    fn connection(
        &mut self,
        proc: &mut Process,
        pin: Option<&(&str, Direction, Option<u32>)>,
        expr: &Expr,
        dims: &[Dim],
    ) {
        let dir = pin.map(|p| p.1);
        if !matches!(dir, Some(Direction::Output)) {
            self.read(proc, expr);
        }
        if matches!(dir, Some(Direction::Output | Direction::Inout)) {
            let pieces = self.targets(proc, expr);
            self.record(proc, &mut Flow::default(), &pieces, &[], false, expr.span);
        }
        if let Some((_, _, Some(width))) = pin {
            let instances = dims.iter().try_fold(1u32, |n, d| {
                let len = match d {
                    Dim::Range(a, b) => {
                        u32::try_from(self.sizes.int(a)?.abs_diff(self.sizes.int(b)?))
                            .ok()?
                            .checked_add(1)?
                    }
                    Dim::Size(a) => u32::try_from(self.sizes.int(a)?).ok()?,
                    Dim::Unsupported(_) => return None,
                };
                n.checked_mul(len)
            });
            let matching_array =
                instances
                    .and_then(|n| n.checked_mul(*width))
                    .is_some_and(|combined| {
                        self.sizes
                            .expr(expr)
                            .is_some_and(|layout| layout.width() == combined)
                    });
            if !matching_array {
                self.width(*width, expr, true);
            }
        }
    }

    fn finish(&mut self, span: Span) {
        for (signal, owner, span) in &self.roms {
            let s = &self.signals[*signal];
            if s.drives.keys().any(|id| id != owner) {
                self.findings.add(
                    TIMING,
                    *span,
                    format!(
                        "initial writes to '{}' do not initialize a read-only array",
                        s.name
                    ),
                );
            }
        }
        for (index, s) in self.signals.iter().enumerate() {
            if s.local {
                continue;
            }
            let mut drives = Vec::new();
            for (bits, pos) in s.drives.values() {
                if bits
                    .iter()
                    .any(|bit| drives.iter().any(|other| bit.overlaps(*other)))
                {
                    self.findings.add(
                        MULTI,
                        *pos,
                        format!("'{}' has multiple concurrent drivers", s.name),
                    );
                }
                drives = union(drives, bits.iter().copied());
            }
            let is_input = matches!(
                s.dir,
                Some(Direction::Input | Direction::Inout | Direction::Ref)
            );
            let exposed = s.dir == Some(Direction::Output);
            if !is_input
                && (s.read.iter().any(|bits| !covered(*bits, &drives))
                    || exposed && !covered(self.whole(index), &drives))
            {
                self.findings.add(
                    UNDRIVEN,
                    s.span,
                    format!("'{}' is read or exposed with undriven bits", s.name),
                );
            }
            if s.read.is_empty() && !exposed && s.dir != Some(Direction::Inout) {
                self.findings
                    .add(UNUSED, s.span, format!("'{}' is never read", s.name));
            }
        }
        if !self.findings.limited {
            self.cycles(span);
        }
    }

    fn cycles(&mut self, span: Span) {
        let mut owners = vec![Vec::new(); self.signals.len()];
        for (index, dependency) in self.dependencies.iter().enumerate() {
            owners[dependency.output.signal].push(index);
        }
        let mut graph = vec![Vec::new(); self.dependencies.len()];
        let mut edges = 0usize;
        for (index, dependency) in self.dependencies.iter().enumerate() {
            for input in &dependency.inputs {
                for &owner in &owners[input.signal] {
                    edges += 1;
                    if edges > self.findings.options.limits.dependency_edges {
                        self.findings
                            .add(LIMIT, span, "lint combinational graph budget reached");
                        return;
                    }
                    if input.overlaps(self.dependencies[owner].output) {
                        graph[index].push(owner);
                    }
                }
            }
        }
        let mut color = vec![0u8; graph.len()];
        let mut reported = BTreeSet::new();
        for start in 0..graph.len() {
            if color[start] != 0 {
                continue;
            }
            color[start] = 1;
            let mut stack = vec![(start, 0)];
            while let Some((node, at)) = stack.last_mut() {
                let Some(&next) = graph[*node].get(*at) else {
                    color[*node] = 2;
                    stack.pop();
                    continue;
                };
                *at += 1;
                if color[next] == 0 {
                    color[next] = 1;
                    stack.push((next, 0));
                } else if color[next] == 1 {
                    let dependency = &self.dependencies[next];
                    if reported.insert(dependency.output.signal) {
                        let signal = &self.signals[dependency.output.signal];
                        self.findings.add(
                            LOOP,
                            dependency.span,
                            format!("zero-delay cycle through '{}'", signal.name),
                        );
                    }
                }
            }
        }
    }
}

fn selectors<'a>(mut expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    loop {
        match &expr.kind {
            ExprKind::Index(base, i) => {
                out.push(i);
                expr = base;
            }
            ExprKind::Slice {
                base, left, right, ..
            } => {
                out.extend([left.as_ref(), right.as_ref()]);
                expr = base;
            }
            ExprKind::Member(base, _) => expr = base,
            _ => break,
        }
    }
}

fn instance_ports<'m>(
    module: &'m Module,
    params: &[ParamAssign],
    parent: &Sizes,
) -> Vec<(&'m str, Direction, Option<u32>)> {
    let mut sizes = Sizes::default();
    let mut named = BTreeMap::new();
    let mut ordered = Vec::new();
    for p in params {
        match p {
            ParamAssign::Named(name, Some(ParamValue::Expr(expr))) => {
                named.insert(name.name.as_str(), parent.int(expr));
            }
            ParamAssign::Ordered(ParamValue::Expr(expr)) => ordered.push(parent.int(expr)),
            ParamAssign::Ordered(ParamValue::Type(_)) => ordered.push(None),
            _ => {}
        }
    }
    let mut position = 0;
    for p in &module.params {
        let (ParamKind::Value { name, .. } | ParamKind::Type { name, .. }) = &p.kind;
        let value = if p.local {
            None
        } else {
            let value = named
                .get(name.name.as_str())
                .copied()
                .flatten()
                .or_else(|| ordered.get(position).copied().flatten());
            position += 1;
            value
        };
        sizes.parameter(p, value);
    }
    let width = |ty, dims| sizes.layout(ty, dims).map(|layout| layout.width());
    match &module.ports {
        PortList::Ansi(ports) => ports
            .iter()
            .map(|p| {
                (
                    p.name.name.as_str(),
                    p.dir,
                    p.interface
                        .is_none()
                        .then(|| width(&p.ty, &p.unpacked))
                        .flatten(),
                )
            })
            .collect(),
        PortList::NonAnsi(ports) => ports
            .iter()
            .filter_map(|p| {
                let name = p.expr.as_ref()?.as_ident()?;
                module.items.iter().find_map(|item| match item {
                    ModuleItem::PortDecl(decl) => {
                        decl.names.iter().find(|(n, _, _)| n.name == name.name).map(
                            |(_, dims, _)| {
                                (
                                    p.external.as_ref().unwrap_or(name).name.as_str(),
                                    decl.dir,
                                    width(&decl.ty, dims),
                                )
                            },
                        )
                    }
                    _ => None,
                })
            })
            .collect(),
        PortList::None => Vec::new(),
    }
}

#[derive(Clone, Copy)]
struct CasePattern {
    value: u64,
    care: u64,
    x: u64,
    z: u64,
}

impl CasePattern {
    fn from_expr(
        expr: &Expr,
        width: u32,
        kind: CaseKind,
        inside: bool,
        sizes: &Sizes,
    ) -> Option<Self> {
        let mask = u64::MAX >> (64 - width);
        let mut p = CasePattern {
            value: 0,
            care: mask,
            x: 0,
            z: 0,
        };
        match &expr.kind {
            ExprKind::Number(l) if l.size.unwrap_or(32) <= 64 && l.digits.len() <= 64 => {
                let mut bits = l.bits().ok()?;
                let top = bits.last().copied().unwrap_or(Bit4::Zero);
                let fill = if l.is_signed() || top.is_unknown() {
                    top
                } else {
                    Bit4::Zero
                };
                bits.resize(width as usize, fill);
                for (i, bit) in bits.into_iter().enumerate() {
                    p.set(i, bit, kind, inside);
                }
            }
            ExprKind::UnbasedUnsized(c) => {
                let bit = match c {
                    '1' => Bit4::One,
                    '0' => Bit4::Zero,
                    'x' => Bit4::X,
                    _ => Bit4::Z,
                };
                for i in 0..width as usize {
                    p.set(i, bit, kind, inside);
                }
            }
            _ => p.value = sizes.int(expr)? as u64 & mask,
        }
        Some(p)
    }

    fn set(&mut self, index: usize, bit: Bit4, kind: CaseKind, inside: bool) {
        let mask = 1u64 << index;
        match bit {
            Bit4::One => self.value |= mask,
            Bit4::Z if inside || kind != CaseKind::Case => self.care &= !mask,
            Bit4::X if inside || kind == CaseKind::Casex => self.care &= !mask,
            Bit4::X => self.x |= mask,
            Bit4::Z => self.z |= mask,
            Bit4::Zero => {}
        }
    }

    fn overlaps(self, other: Self) -> bool {
        ((self.value ^ other.value) | (self.x ^ other.x) | (self.z ^ other.z))
            & self.care
            & other.care
            == 0
    }

    fn matches(self, value: u64) -> bool {
        self.x == 0 && self.z == 0 && value & self.care == self.value
    }
}
