// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Hierarchical value overrides are collected before the target instances are specialized.

#![deny(unsafe_code)]

use rusteda_formats::verilog::Span;
use rusteda_formats::verilog::ast::{Expr, ExprKind};

use super::module::ParamValueE;
use super::{EResult, Elaborator, ScopeId};

impl Elaborator<'_> {
    pub(super) fn collect_defparam(&mut self, scope: ScopeId, span: Span) -> EResult<()> {
        let syntax = self.defparam_syntax.and_then(|m| m.get(&span));
        let raw;
        let assignments = if let Some(assignments) = syntax {
            assignments
        } else {
            raw = crate::ingest::sv::from_span(self.sm, span)?;
            &raw
        };
        for assignment in assignments {
            let ExprKind::Member(base, name) = &assignment.lhs.kind else {
                return Err(self.err(
                    "S0122",
                    span,
                    "defparam needs a hierarchical parameter target",
                ));
            };
            let mut path = String::new();
            self.defparam_path(scope, base, &mut path, span)?;
            let path = self.hier_name(scope, &path);
            let value = self.eval_const(scope, &assignment.rhs, None)?;
            let overrides = self.defparams.entry(path).or_default();
            if overrides.iter().any(|(n, _, _)| n == &name.name) {
                return Err(self.err(
                    "S0122",
                    span,
                    format!("multiple defparams override '{}'", name.name),
                ));
            }
            overrides.push((name.name.clone(), ParamValueE::Value(value), span));
        }
        Ok(())
    }

    fn defparam_path(
        &mut self,
        scope: ScopeId,
        expr: &Expr,
        out: &mut String,
        span: Span,
    ) -> EResult<()> {
        match &expr.kind {
            ExprKind::Ident(id) if id.scope.is_none() => out.push_str(&id.name.name),
            ExprKind::Member(base, name) => {
                self.defparam_path(scope, base, out, span)?;
                out.push('.');
                out.push_str(&name.name);
            }
            ExprKind::Index(base, index) => {
                self.defparam_path(scope, base, out, span)?;
                let idx = self.eval_const_int(scope, index)?;
                out.push_str(&format!("[{idx}]"));
            }
            _ => return Err(self.err("S0122", span, "invalid hierarchical defparam target")),
        }
        Ok(())
    }
}
