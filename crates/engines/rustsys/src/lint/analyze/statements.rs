// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

use super::*;

impl Analyzer<'_, '_> {
    pub(super) fn always(&mut self, a: &Always) {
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

    pub(super) fn initial(&mut self, stmt: &Stmt) {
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

    pub(super) fn assignment(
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

    pub(super) fn width(&mut self, expected: u32, expr: &Expr, port: bool) {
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

    pub(super) fn read(&mut self, proc: &mut Process, e: &Expr) -> Vec<Bits> {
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

    pub(super) fn targets(&mut self, proc: &mut Process, expr: &Expr) -> Vec<(Bits, bool)> {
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

    pub(super) fn record(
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
}
