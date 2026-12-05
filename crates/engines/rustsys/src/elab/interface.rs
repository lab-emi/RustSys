// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Interfaces share the original instance's signals through a checked modport view.

#![deny(unsafe_code)]

use rusteda_formats::verilog::Span;
use rusteda_formats::verilog::ast::{
    self, AnsiPort, Expr, ExprKind, SliceKind, TypeKind, UnitKind,
};

use super::hier::ArrayElement;
use super::types::Range;
use super::{EResult, Elaborator, ScopeId, Symbol};

impl<'a> Elaborator<'a> {
    pub(super) fn interface_port(
        &self,
        scope: ScopeId,
        p: &'a AnsiPort,
    ) -> Option<(&'a str, Option<&'a str>)> {
        if let Some((interface, view)) = &p.interface {
            return Some((&interface.name, view.as_ref().map(|n| n.name.as_str())));
        }
        // The common parser represents a modport-free typed interface as a named type.
        if let TypeKind::Named(path) = &p.ty.kind
            && path.scope.is_none()
            && self
                .modules
                .get(&path.name.name)
                .is_some_and(|m| m.kind == UnitKind::Interface)
            && !matches!(self.lookup(scope, &path.name.name), Some(Symbol::Type(_)))
        {
            return Some((&path.name.name, None));
        }
        None
    }

    pub(super) fn bind_interface(
        &mut self,
        scope: ScopeId,
        parent: ScopeId,
        p: &AnsiPort,
        (interface, required_view): (&str, Option<&str>),
        expr: &Expr,
        array: Option<ArrayElement>,
    ) -> EResult<()> {
        if p.default.is_some() || p.unpacked.len() > super::MAX_INSTANCE_DEPTH {
            return Err(self.err(
                "S0136",
                p.span,
                "an interface port cannot have a default or an excessive array rank",
            ));
        }
        let object = match &expr.kind {
            ExprKind::Slice { base, .. } => base.as_ref(),
            _ => expr,
        };
        let symbol = if let Some(id) = object.as_ident() {
            self.lookup(parent, &id.name)
        } else {
            self.hier_symbol(parent, object)
                .transpose()?
                .map(|(sym, _)| sym)
        };
        let Some(Symbol::Interface(bound, actual_view)) = symbol else {
            return Err(self.err(
                "S0136",
                expr.span,
                "interface port must connect to an interface instance",
            ));
        };
        let view = match (required_view, actual_view) {
            (Some(required), Some(actual)) if required != actual => {
                return Err(self.err(
                    "S0136",
                    expr.span,
                    format!("expected modport {required}, found {actual}"),
                ));
            }
            (Some(required), _) => Some(required.to_owned()),
            (_, actual) => actual,
        };
        let mut bound = bound;
        let mut range = self.interface_slice(parent, bound, expr)?;
        if let ([], Some(actual), Some(element)) = (p.unpacked.as_slice(), range, array)
            && actual.len() == element.count
        {
            let index = actual.index_at_position(element.offset);
            bound = self.interface_element(bound, index, expr.span)?;
            range = self.scopes[bound].interface_range;
        }
        let dims = p
            .unpacked
            .iter()
            .map(|d| self.unpacked_range(scope, d))
            .collect::<EResult<Vec<_>>>()?;
        let bound = self.alias_interface(
            scope,
            (bound, range),
            &dims,
            (interface, view.as_deref()),
            expr.span,
        )?;
        self.declare(
            scope,
            &p.name.name,
            Symbol::Interface(bound, view),
            p.name.span,
        )
    }

    fn interface_slice(
        &mut self,
        parent: ScopeId,
        bound: ScopeId,
        expr: &Expr,
    ) -> EResult<Option<Range>> {
        let range = self.scopes[bound].interface_range;
        let ExprKind::Slice {
            kind, left, right, ..
        } = &expr.kind
        else {
            return Ok(range);
        };
        let range = range.ok_or_else(|| {
            self.err(
                "S0136",
                expr.span,
                "expected an interface array before the slice",
            )
        })?;
        let first = self.eval_const_int(parent, left)?;
        let last = self.eval_const_int(parent, right)?;
        let invalid = || self.err("S0136", expr.span, "invalid interface array slice");
        let ascending = range.left <= range.right;
        let slice = if *kind == SliceKind::Const {
            Range {
                left: first,
                right: last,
            }
        } else {
            let width = last
                .checked_sub(1)
                .filter(|n| *n >= 0)
                .ok_or_else(invalid)?;
            let (lo, hi) = if *kind == SliceKind::Up {
                (Some(first), first.checked_add(width))
            } else {
                (first.checked_sub(width), Some(first))
            };
            let (lo, hi) = (lo.ok_or_else(invalid)?, hi.ok_or_else(invalid)?);
            if ascending {
                Range {
                    left: lo,
                    right: hi,
                }
            } else {
                Range {
                    left: hi,
                    right: lo,
                }
            }
        };
        if range.offset(slice.left).is_none()
            || range.offset(slice.right).is_none()
            || slice.left != slice.right && (slice.left < slice.right) != ascending
        {
            return Err(invalid());
        }
        Ok(Some(slice))
    }

    fn interface_element(&self, array: ScopeId, index: i64, at: Span) -> EResult<ScopeId> {
        self.scopes[array]
            .iterations
            .get(&index)
            .copied()
            .ok_or_else(|| {
                self.err(
                    "S0136",
                    at,
                    format!("interface array has no element at index {index}"),
                )
            })
    }

    /// Alias the actual instances in declaration order, with the formal port's indices.
    fn alias_interface(
        &mut self,
        scope: ScopeId,
        (bound, range): (ScopeId, Option<Range>),
        dims: &[Range],
        expected: (&str, Option<&str>),
        at: Span,
    ) -> EResult<ScopeId> {
        match (dims.split_first(), range) {
            (None, None) => self.validate_interface(bound, expected.0, expected.1, at),
            (Some((formal, remaining)), Some(actual)) if formal.len() == actual.len() => {
                let alias = self.hierarchy_scope(scope, self.scopes[scope].path.clone(), at)?;
                self.scopes[alias].interface_range = Some(*formal);
                for position in 0..formal.len() {
                    let index = actual.index_at_position(position);
                    let child = self.interface_element(bound, index, at)?;
                    let child_range = self.scopes[child].interface_range;
                    let child =
                        self.alias_interface(alias, (child, child_range), remaining, expected, at)?;
                    self.scopes[alias]
                        .iterations
                        .insert(formal.index_at_position(position), child);
                }
                Ok(alias)
            }
            _ => Err(self.err(
                "S0136",
                at,
                "interface port and actual have different array shapes",
            )),
        }
    }

    fn validate_interface(
        &self,
        bound: ScopeId,
        interface: &str,
        view: Option<&str>,
        at: Span,
    ) -> EResult<ScopeId> {
        let instance_type = self.scopes[bound].module.as_deref();
        if interface != "interface" && instance_type != Some(interface) {
            let actual = instance_type.unwrap_or("<unknown>");
            return Err(self.err(
                "S0136",
                at,
                format!("expected interface {interface}, found {actual}"),
            ));
        }
        if let Some(name) = view {
            let port = self.scopes[bound].modports.get(name).ok_or_else(|| {
                self.err("S0136", at, format!("interface has no modport '{name}'"))
            })?;
            if let Some(span) = port.unsupported {
                return Err(self.err(
                    "S0136",
                    span,
                    "modport expressions, subroutines and clocking blocks are unsupported",
                ));
            }
            for (direction, id) in &port.ports {
                if *direction == ast::Direction::Ref
                    || !matches!(
                        self.scopes[bound].names.get(&id.name),
                        Some(Symbol::Signal(_))
                    )
                {
                    return Err(self.err(
                        "S0136",
                        id.span,
                        format!("invalid signal '{}' in modport '{name}'", id.name),
                    ));
                }
            }
        }
        Ok(bound)
    }
}
