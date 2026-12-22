// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

use super::*;

/// The text of a literal in `e`, a bit index included, that has an `x` or `z` bit.
pub(super) fn unknown_literal<'s>(sm: &'s SourceMap, e: &Expr) -> Option<&'s str> {
    let unknown = match &e.kind {
        ExprKind::Number(l) => l.bits().is_ok_and(|b| b.iter().any(|x| x.is_unknown())),
        ExprKind::UnbasedUnsized(c) => matches!(c, 'x' | 'z'),
        ExprKind::Index(b, i) => {
            return unknown_literal(sm, b).or_else(|| unknown_literal(sm, i));
        }
        _ => false,
    };
    unknown.then(|| sm.snippet(e.span))
}

/// The value of an integer literal of a declared range or a bit index as Verilog reads it, a
/// signed literal with its top bit set being negative; `None` outside 32 bits.
pub(super) fn int_value(l: &Literal) -> Result<Option<i64>, String> {
    let mut bits = l.bits()?;
    let negative = l.is_signed() && bits.last() == Some(&Bit4::One);
    let fill = if negative { Bit4::One } else { Bit4::Zero };
    if bits.len() < 32 {
        bits.resize(32, fill);
    }
    if bits[31..].iter().any(|b| *b != fill) {
        return Ok(None);
    }
    let low =
        bits[..31].iter().enumerate().fold(
            0i64,
            |a, (k, b)| if *b == Bit4::One { a | 1 << k } else { a },
        );
    Ok(Some(if negative { low - (1 << 31) } else { low }))
}

pub(super) fn kind_name(k: NetKind) -> &'static str {
    match k {
        NetKind::Wire => "wire",
        NetKind::Tri => "tri",
        NetKind::Uwire => "uwire",
        NetKind::Wand => "wand",
        NetKind::Wor => "wor",
        NetKind::Triand => "triand",
        NetKind::Trior => "trior",
        NetKind::Tri0 => "tri0",
        NetKind::Tri1 => "tri1",
        NetKind::Trireg => "trireg",
        NetKind::Supply0 => "supply0",
        NetKind::Supply1 => "supply1",
        NetKind::Interconnect => "interconnect",
    }
}

/// Rejects a net kind that resolves several drivers, pulls an undriven net or stores charge: the
/// model gives a net one driver, as `wire`, `tri`, `uwire` and variables have (CHECK-REQ-0023).
pub(super) fn one_driver(
    sm: &SourceMap,
    kind: Option<NetKind>,
    what: &str,
    at: Span,
) -> Result<(), String> {
    match kind {
        Some(
            k @ (NetKind::Wand
            | NetKind::Wor
            | NetKind::Triand
            | NetKind::Trior
            | NetKind::Tri0
            | NetKind::Tri1
            | NetKind::Trireg
            | NetKind::Interconnect),
        ) => Err(unmodeled(
            NET_KIND,
            sm,
            at,
            format!(
                "{what} is declared {}; the checker models nets with one driver and supply \
                 nets, not the resolution of {} nets",
                kind_name(k),
                kind_name(k)
            ),
        )),
        _ => Ok(()),
    }
}

/// The value of a supply net: `supply1` is 1 and `supply0` is 0 whatever drives it.
pub(super) fn supply_value(kind: Option<NetKind>) -> Option<bool> {
    match kind {
        Some(NetKind::Supply0) => Some(false),
        Some(NetKind::Supply1) => Some(true),
        _ => None,
    }
}

/// Rejects a data type other than the bit types of netlists, whose value the model would read
/// as something else (CHECK-REQ-0020).
pub(super) fn bit_type(
    sm: &SourceMap,
    ty: &ast::DataType,
    what: &str,
    at: Span,
) -> Result<(), String> {
    match ty.kind {
        TypeKind::Implicit | TypeKind::Logic | TypeKind::Reg | TypeKind::Bit => Ok(()),
        _ => Err(located(
            sm,
            at,
            format!(
                "{what} has a data type other than logic, reg or bit, which netlists do not use"
            ),
        )),
    }
}

/// The declared `[left:right]` range of `what`, a port or net, if any.
pub(super) fn range_of(
    sm: &SourceMap,
    dims: &[ast::Dim],
    what: &str,
) -> Result<Option<(i64, i64)>, String> {
    let bound = |e: &Expr| -> Result<i64, String> {
        if let Some(t) = unknown_literal(sm, e) {
            return Err(unmodeled(
                UNKNOWN_BIT,
                sm,
                e.span,
                format!("{what}: range bound {t} has an x or z bit"),
            ));
        }
        let ExprKind::Number(l) = &e.kind else {
            return Err(located(
                sm,
                e.span,
                format!("{what}: netlist ranges must be integer literals"),
            ));
        };
        int_value(l)?.ok_or_else(|| {
            located(
                sm,
                e.span,
                format!(
                    "{what}: range bound {} is outside 32 bits",
                    sm.snippet(e.span)
                ),
            )
        })
    };
    let r = match dims {
        [] => return Ok(None),
        [ast::Dim::Range(l, r)] => (bound(l)?, bound(r)?),
        _ => return Err(format!("{what}: unsupported netlist dimension")),
    };
    if (r.0 - r.1).unsigned_abs() >= MAX_NET_BITS {
        return Err(format!("{what} is wider than {MAX_NET_BITS} bits"));
    }
    Ok(Some(r))
}
