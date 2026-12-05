// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Collect only the side-effect-free statement shapes eligible for SRAM binding.

#![deny(unsafe_code)]

use rusteda_formats::verilog::ast::{
    Always, AlwaysKind, AssignOp, BinOp, Edge, EventExpr, Expr, ExprKind, Stmt, StmtKind,
    TimingCtrl, TypeKind,
};

const MAX_NESTING: usize = 12;
const MAX_STATEMENTS: usize = 4096;

#[derive(Debug, Clone, Copy)]
pub(super) struct Guard<'a> {
    pub expr: &'a Expr,
    pub asserted: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Word<'a> {
    pub name: &'a str,
    pub address: &'a Expr,
}

fn word(expr: &Expr) -> Option<Word<'_>> {
    let ExprKind::Index(base, address) = &expr.kind else {
        return None;
    };
    Some(Word {
        name: &base.as_ident()?.name,
        address,
    })
}

pub(super) fn selection_base(expr: &Expr) -> Option<&Expr> {
    match &expr.kind {
        ExprKind::Index(base, _) | ExprKind::Slice { base, .. } => Some(base),
        _ => None,
    }
}

#[derive(Debug)]
pub(super) struct LaneLoop<'a> {
    pub var: &'a str,
    pub start: &'a Expr,
    pub limit: &'a Expr,
    pub increment: Option<&'a Expr>,
    pub signed: Option<bool>,
    pub outer_guards: usize,
    /// Reference count in the loop header, for a module-scope induction variable.
    pub external_uses: Option<usize>,
}

impl<'a> LaneLoop<'a> {
    fn parse(stmt: &'a StmtKind) -> Option<(&'a Stmt, Self)> {
        let StmtKind::For {
            init,
            cond: Some(cond),
            step,
            body,
        } = stmt
        else {
            return None;
        };
        let [init] = init.as_slice() else { return None };
        let var = init.lhs.as_ident()?.name.as_str();
        if let Some(ty) = &init.ty {
            if !matches!(ty.kind, TypeKind::Int | TypeKind::Integer) || !ty.packed.is_empty() {
                return None;
            }
        }
        let ExprKind::Binary(BinOp::Lt, lhs, limit) = &cond.kind else {
            return None;
        };
        if lhs.as_ident()?.name != var {
            return None;
        }
        let [step] = step.as_slice() else { return None };
        let (increment, uses) = match &step.kind {
            StmtKind::IncDec { target, inc: true } if target.as_ident()?.name == var => (None, 3),
            StmtKind::Assign {
                lhs,
                op: AssignOp::Compound(BinOp::Add),
                rhs,
                nonblocking: false,
            } if lhs.as_ident()?.name == var => (Some(rhs), 3),
            StmtKind::Assign {
                lhs,
                op: AssignOp::Eq,
                rhs,
                nonblocking: false,
            } if lhs.as_ident()?.name == var => {
                let ExprKind::Binary(BinOp::Add, lhs, rhs) = &rhs.kind else {
                    return None;
                };
                if lhs.as_ident()?.name != var {
                    return None;
                }
                (Some(rhs.as_ref()), 4)
            }
            _ => return None,
        };
        Some((
            body,
            Self {
                var,
                start: &init.rhs,
                limit,
                increment,
                signed: init.ty.as_ref().map(|ty| ty.signing.unwrap_or(true)),
                outer_guards: 0,
                external_uses: init.ty.is_none().then_some(uses),
            },
        ))
    }
}

#[derive(Debug)]
pub(super) struct Write<'a> {
    pub word: Word<'a>,
    pub part: Option<&'a Expr>,
    pub value: &'a Expr,
    pub guards: Vec<Guard<'a>>,
    pub nonblocking: bool,
    pub order: usize,
    pub lanes: Option<LaneLoop<'a>>,
}

#[derive(Debug)]
pub(super) struct Read<'a> {
    pub word: Word<'a>,
    pub target: &'a str,
    pub guards: Vec<Guard<'a>>,
    pub order: usize,
}

#[derive(Debug)]
pub(super) struct Forward<'a> {
    pub target: &'a str,
    pub value: &'a Expr,
    pub guards: Vec<Guard<'a>>,
}

#[derive(Debug)]
pub(super) struct Process<'a> {
    pub item: usize,
    pub clock: &'a EventExpr,
    pub writes: Vec<Write<'a>>,
    pub reads: Vec<Read<'a>>,
    pub forwards: Vec<Forward<'a>>,
}

impl<'a> Process<'a> {
    pub fn parse(always: &'a Always, item: usize) -> Option<Self> {
        if !matches!(always.kind, AlwaysKind::Always | AlwaysKind::Ff) {
            return None;
        }
        let StmtKind::Timed {
            ctrl: TimingCtrl::Events(events),
            body,
        } = &always.body.kind
        else {
            return None;
        };
        let [clock] = events.as_slice() else {
            return None;
        };
        if clock.iff.is_some() || !matches!(clock.edge, Edge::Pos | Edge::Neg) {
            return None;
        }
        let mut process = Self {
            item,
            clock,
            writes: Vec::new(),
            reads: Vec::new(),
            forwards: Vec::new(),
        };
        let mut budget = MAX_STATEMENTS;
        process.collect(body, &mut Vec::new(), &mut budget, 0, false)?;
        Some(process)
    }

    pub fn memory(&self) -> Option<&'a str> {
        let mut names = self
            .writes
            .iter()
            .map(|w| w.word.name)
            .chain(self.reads.iter().map(|r| r.word.name));
        let name = names.next()?;
        names.all(|n| n == name).then_some(name)
    }

    fn collect(
        &mut self,
        stmt: &'a Stmt,
        guards: &mut Vec<Guard<'a>>,
        budget: &mut usize,
        depth: usize,
        in_loop: bool,
    ) -> Option<()> {
        if depth > MAX_NESTING || stmt.label.is_some() {
            return None;
        }
        *budget = budget.checked_sub(1)?;
        match &stmt.kind {
            StmtKind::Null => {}
            StmtKind::Block { name, decls, stmts } if name.is_none() && decls.is_empty() => {
                for stmt in stmts {
                    self.collect(stmt, guards, budget, depth + 1, in_loop)?;
                }
            }
            StmtKind::If {
                qual: None,
                cond,
                then,
                els,
            } => {
                guards.push(Guard {
                    expr: cond,
                    asserted: true,
                });
                self.collect(then, guards, budget, depth + 1, in_loop)?;
                if let Some(els) = els {
                    guards.last_mut()?.asserted = false;
                    self.collect(els, guards, budget, depth + 1, in_loop)?;
                }
                guards.pop();
            }
            StmtKind::Assign {
                lhs,
                op: AssignOp::Eq,
                rhs,
                nonblocking,
            } => {
                let selection = selection_base(lhs).and_then(word);
                if let Some(word) = word(lhs).or(selection) {
                    self.writes.push(Write {
                        word,
                        part: selection.map(|_| lhs),
                        value: rhs,
                        guards: guards.clone(),
                        nonblocking: *nonblocking,
                        order: MAX_STATEMENTS - *budget,
                        lanes: None,
                    });
                } else if *nonblocking && !in_loop {
                    let target = &lhs.as_ident()?.name;
                    let order = MAX_STATEMENTS - *budget;
                    if let ExprKind::Cond(cond, yes, no) = &rhs.kind {
                        guards.push(Guard {
                            expr: cond,
                            asserted: true,
                        });
                        self.output(target, yes, guards, order);
                        guards.last_mut()?.asserted = false;
                        self.output(target, no, guards, order);
                        guards.pop();
                    } else {
                        self.output(target, rhs, guards, order);
                    }
                } else {
                    return None;
                }
            }
            StmtKind::For { .. } if !in_loop => {
                let (body, mut lanes) = LaneLoop::parse(&stmt.kind)?;
                lanes.outer_guards = guards.len();
                let first = self.writes.len();
                self.collect(body, guards, budget, depth + 1, true)?;
                let [write] = &mut self.writes[first..] else {
                    return None;
                };
                if write.guards.len() == lanes.outer_guards {
                    return None;
                }
                write.lanes = Some(lanes);
            }
            _ => return None,
        }
        Some(())
    }

    fn output(&mut self, target: &'a str, value: &'a Expr, guards: &[Guard<'a>], order: usize) {
        if let Some(word) = word(value) {
            self.reads.push(Read {
                word,
                target,
                guards: guards.to_vec(),
                order,
            });
        } else {
            self.forwards.push(Forward {
                target,
                value,
                guards: guards.to_vec(),
            });
        }
    }
}

/// Count references within the expression forms permitted in the mask lane selectors.
pub(super) fn uses(expr: &Expr, var: &str) -> usize {
    match &expr.kind {
        ExprKind::Ident(path) => usize::from(path.scope.is_none() && path.name.name == var),
        ExprKind::Unary(_, a) => uses(a, var),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => uses(a, var) + uses(b, var),
        ExprKind::Slice {
            base, left, right, ..
        } => uses(base, var) + uses(left, var) + uses(right, var),
        _ => 0,
    }
}
