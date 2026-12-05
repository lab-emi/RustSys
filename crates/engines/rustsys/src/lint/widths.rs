// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Self-determined widths and small constant expressions used by the source checks.

#![deny(unsafe_code)]

use rusteda_formats::verilog::{ast::*, number::Bit4};
use std::collections::BTreeMap;

use crate::elab::types::Range;

#[derive(Debug, Clone)]
pub(super) struct Layout {
    pub unpacked: Vec<Range>,
    pub packed: Vec<Range>,
    pub base: u32,
    fields: Vec<(String, Layout, u32)>,
}

impl Layout {
    pub fn scalar() -> Self {
        Self::bits(1)
    }
    fn bits(base: u32) -> Self {
        Self {
            unpacked: Vec::new(),
            packed: Vec::new(),
            base,
            fields: Vec::new(),
        }
    }
    pub fn width(&self) -> u32 {
        self.packed
            .iter()
            .fold(self.base, |n, d| n.saturating_mul(d.len()))
    }
    pub fn total(&self) -> u32 {
        self.unpacked
            .iter()
            .fold(self.width(), |n, d| n.saturating_mul(d.len()))
    }
    pub fn member(&self, name: &str) -> Option<(&Layout, u32)> {
        if !self.packed.is_empty() || !self.unpacked.is_empty() {
            return None;
        }
        self.fields
            .iter()
            .find(|(field, _, _)| field == name)
            .map(|(_, layout, offset)| (layout, *offset))
    }

    pub fn select(&mut self) -> Option<(Range, u32)> {
        if !self.unpacked.is_empty() {
            let range = self.unpacked.remove(0);
            return Some((range, self.total()));
        }
        if !self.packed.is_empty() {
            let range = self.packed.remove(0);
            return Some((range, self.width()));
        }
        if self.base > 1 {
            let range = Range::down(self.base);
            self.base = 1;
            self.fields.clear();
            return Some((range, 1));
        }
        None
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct Sizes {
    pub constants: BTreeMap<String, i64>,
    pub signals: BTreeMap<String, Layout>,
    pub types: BTreeMap<String, Layout>,
}

impl Sizes {
    pub fn int(&self, expr: &Expr) -> Option<i64> {
        match &expr.kind {
            ExprKind::Number(l) if l.size.unwrap_or(32) <= 64 && l.digits.len() <= 64 => {
                let bits = l.bits().ok()?;
                let mut value = 0u64;
                for (i, bit) in bits.iter().enumerate() {
                    match bit {
                        Bit4::One => value |= 1u64.checked_shl(i as u32)?,
                        Bit4::Zero => {}
                        _ => return None,
                    }
                }
                if l.is_signed() && bits.last() == Some(&Bit4::One) && bits.len() < 64 {
                    value |= u64::MAX << bits.len();
                }
                Some(value as i64)
            }
            ExprKind::UnbasedUnsized('0' | '1') => {
                Some(if matches!(expr.kind, ExprKind::UnbasedUnsized('0')) {
                    0
                } else {
                    -1
                })
            }
            ExprKind::Ident(path) if path.scope.is_none() => {
                self.constants.get(&path.name.name).copied()
            }
            ExprKind::Unary(op, a) => {
                let a = self.int(a)?;
                match op {
                    UnOp::Plus => Some(a),
                    UnOp::Minus => a.checked_neg(),
                    UnOp::BitNot => Some(!a),
                    UnOp::LogNot => Some(i64::from(a == 0)),
                    _ => None,
                }
            }
            ExprKind::Binary(op, a, b) => {
                let a = self.int(a)?;
                let b = self.int(b)?;
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div => a.checked_div(b),
                    BinOp::Mod => a.checked_rem(b),
                    BinOp::Pow => a.checked_pow(b.try_into().ok()?),
                    BinOp::Shl | BinOp::AShl => a.checked_shl(b.try_into().ok()?),
                    BinOp::Shr | BinOp::AShr => a.checked_shr(b.try_into().ok()?),
                    BinOp::Eq | BinOp::CaseEq => Some(i64::from(a == b)),
                    BinOp::Ne | BinOp::CaseNe => Some(i64::from(a != b)),
                    BinOp::Lt => Some(i64::from(a < b)),
                    BinOp::Le => Some(i64::from(a <= b)),
                    BinOp::Gt => Some(i64::from(a > b)),
                    BinOp::Ge => Some(i64::from(a >= b)),
                    BinOp::BitAnd => Some(a & b),
                    BinOp::BitOr => Some(a | b),
                    BinOp::BitXor => Some(a ^ b),
                    BinOp::BitXnor => Some(!(a ^ b)),
                    BinOp::LogAnd => Some(i64::from(a != 0 && b != 0)),
                    BinOp::LogOr => Some(i64::from(a != 0 || b != 0)),
                    _ => None,
                }
            }
            ExprKind::Cond(c, a, b) => self.int(if self.int(c)? != 0 { a } else { b }),
            ExprKind::SysCall { name, args } => {
                let [arg] = args.as_slice() else { return None };
                match name.as_str() {
                    "$bits" => Some(i64::from(self.expr(arg)?.total())),
                    "$clog2" => {
                        let v = u64::try_from(self.int(arg)?).ok()?;
                        Some(i64::from(64 - v.saturating_sub(1).leading_zeros()))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn range(&self, dim: &Dim, unpacked: bool) -> Option<Range> {
        match dim {
            Dim::Range(left, right) => Some(Range {
                left: self.int(left)?,
                right: self.int(right)?,
            }),
            Dim::Size(n) => {
                let n = u32::try_from(self.int(n)?).ok()?;
                (n > 0).then(|| {
                    if unpacked {
                        Range::up(n)
                    } else {
                        Range::down(n)
                    }
                })
            }
            Dim::Unsupported(_) => None,
        }
    }

    pub fn layout(&self, ty: &DataType, unpacked: &[Dim]) -> Option<Layout> {
        let mut layout = match &ty.kind {
            TypeKind::Logic | TypeKind::Reg | TypeKind::Bit | TypeKind::Implicit => {
                Layout::scalar()
            }
            TypeKind::Byte => Layout::bits(8),
            TypeKind::Shortint => Layout::bits(16),
            TypeKind::Integer | TypeKind::Int => Layout::bits(32),
            TypeKind::Time | TypeKind::Longint => Layout::bits(64),
            TypeKind::Named(path) if path.scope.is_none() => {
                self.types.get(&path.name.name)?.clone()
            }
            TypeKind::Enum { base, .. } => match base {
                Some(base) => self.layout(base, &[])?,
                None => Layout::bits(32),
            },
            TypeKind::Struct { members, union, .. } => {
                let mut width = 0u32;
                let mut fields = Vec::new();
                for field in members.iter().rev() {
                    for (id, dims) in field.names.iter().rev() {
                        let layout = self.layout(&field.ty, dims)?;
                        let count = layout.total();
                        fields.push((id.name.clone(), layout, if *union { 0 } else { width }));
                        width = if *union {
                            width.max(count)
                        } else {
                            width.saturating_add(count)
                        };
                    }
                }
                Layout {
                    fields,
                    ..Layout::bits(width)
                }
            }
            TypeKind::TypeOf(e) => self.expr(e)?,
            _ => return None,
        };
        let mut inner: Vec<Range> = unpacked
            .iter()
            .map(|d| self.range(d, true))
            .collect::<Option<_>>()?;
        inner.append(&mut layout.unpacked);
        layout.unpacked = inner;
        let mut packed: Vec<Range> = ty
            .packed
            .iter()
            .map(|d| self.range(d, false))
            .collect::<Option<_>>()?;
        packed.append(&mut layout.packed);
        layout.packed = packed;
        Some(layout)
    }

    pub fn expr(&self, e: &Expr) -> Option<Layout> {
        let width = match &e.kind {
            ExprKind::Ident(path) if path.scope.is_none() => {
                return self.signals.get(&path.name.name).cloned().or_else(|| {
                    self.constants
                        .contains_key(&path.name.name)
                        .then(|| Layout::bits(32))
                });
            }
            ExprKind::Number(value) if value.digits.len() < 1024 => value.width().ok()?,
            ExprKind::Str(value) => (value.len() as u32).saturating_mul(8),
            ExprKind::Member(base, member) => {
                return self
                    .expr(base)?
                    .member(&member.name)
                    .map(|(layout, _)| layout.clone());
            }
            ExprKind::Index(base, _) => {
                let mut layout = self.expr(base)?;
                layout.select()?;
                return Some(layout);
            }
            ExprKind::Slice {
                base,
                kind,
                left,
                right,
            } => {
                let mut layout = self.expr(base)?;
                let unpacked = !layout.unpacked.is_empty();
                layout.select()?;
                let count = self.slice_width(*kind, left, right)?;
                if unpacked {
                    layout.unpacked.insert(0, Range::up(count));
                } else {
                    layout.packed.insert(0, Range::down(count));
                }
                return Some(layout);
            }
            ExprKind::Concat(items) => self.concat(items)?,
            ExprKind::Repl(count, items) => u32::try_from(self.int(count)?)
                .ok()?
                .checked_mul(self.concat(items)?)?,
            ExprKind::Unary(UnOp::Plus | UnOp::Minus | UnOp::BitNot, arg) => {
                self.expr(arg)?.width()
            }
            ExprKind::Unary(..) | ExprKind::Inside(..) => 1,
            ExprKind::Binary(
                BinOp::Pow | BinOp::Shl | BinOp::Shr | BinOp::AShl | BinOp::AShr,
                a,
                _,
            ) => self.expr(a)?.width(),
            ExprKind::Binary(op, a, b) if result_wide(*op) => {
                self.expr(a)?.width().max(self.expr(b)?.width())
            }
            ExprKind::Binary(..) => 1,
            ExprKind::Cond(_, a, b) => self.expr(a)?.width().max(self.expr(b)?.width()),
            ExprKind::Cast { target, expr } => match target {
                CastTarget::Type(ty) => return self.layout(ty, &[]),
                CastTarget::Expr(e) => match e.as_ident().and_then(|id| self.types.get(&id.name)) {
                    Some(ty) => ty.width(),
                    None => u32::try_from(self.int(e)?).ok()?,
                },
                _ => self.expr(expr)?.width(),
            },
            ExprKind::SysCall { name, args } => match name.as_str() {
                "$signed" | "$unsigned" => self.expr(args.first()?)?.width(),
                "$bits" | "$clog2" | "$size" | "$left" | "$right" | "$high" | "$low" => 32,
                _ => return None,
            },
            ExprKind::Type(ty) => return self.layout(ty, &[]),
            _ => return None,
        };
        Some(Layout::bits(width))
    }

    fn concat(&self, items: &[Expr]) -> Option<u32> {
        items
            .iter()
            .try_fold(0u32, |n, e| n.checked_add(self.expr(e)?.width()))
    }

    pub fn slice_width(&self, kind: SliceKind, left: &Expr, right: &Expr) -> Option<u32> {
        let right = self.int(right)?;
        match kind {
            SliceKind::Const => u32::try_from(self.int(left)?.abs_diff(right))
                .ok()?
                .checked_add(1),
            _ => u32::try_from(right).ok().filter(|w| *w > 0),
        }
    }

    /// Unsized literals only diagnose truncation when their value needs the lost bits.
    pub fn effective_width(&self, e: &Expr, context: u32) -> Option<u32> {
        match &e.kind {
            ExprKind::UnbasedUnsized(_) => Some(context),
            ExprKind::Number(n) if n.size.is_none() => {
                let value = self.int(e)?;
                let bits = if value < 0 {
                    65 - (!value).leading_zeros()
                } else {
                    64 - value.leading_zeros()
                };
                Some(context.max(bits))
            }
            ExprKind::Unary(UnOp::Minus | UnOp::Plus, inner) if matches!(&inner.kind, ExprKind::Number(n) if n.size.is_none()) =>
            {
                let value = self.int(e)?;
                let bits = if value < 0 {
                    65 - (!value).leading_zeros()
                } else {
                    64 - value.leading_zeros()
                };
                Some(context.max(bits))
            }
            _ => Some(self.expr(e)?.width()),
        }
    }

    pub fn parameter(&mut self, parameter: &ParamDecl, value: Option<i64>) {
        match &parameter.kind {
            ParamKind::Value { name, default, .. } => {
                if let Some(value) = value.or_else(|| default.as_ref().and_then(|e| self.int(e))) {
                    self.constants.insert(name.name.clone(), value);
                }
            }
            ParamKind::Type { name, default } => {
                if let Some(layout) = default.as_ref().and_then(|ty| self.layout(ty, &[])) {
                    self.types.insert(name.name.clone(), layout);
                }
            }
        }
    }
}

fn result_wide(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Mod
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::BitXnor
    )
}

pub(super) fn matched_operands(op: BinOp) -> bool {
    result_wide(op)
        || matches!(
            op,
            BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::Eq
                | BinOp::Ne
                | BinOp::CaseEq
                | BinOp::CaseNe
                | BinOp::WildEq
                | BinOp::WildNe
        )
}
