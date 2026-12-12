// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Bounded RTL module-interface inspection for mixed-signal integration (`rustsys.module-interface.v1`).
//!
//! Elaborates packages, parameters (including overrides), and ANSI / non-ANSI port declarations
//! without lowering behavioral statements, preserving exact declared vector bounds, signedness,
//! parameter metadata, and source spans.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use rusteda_formats::verilog::ast::{Direction, Item, ModuleItem, ParamKind};
use rusteda_formats::verilog::{
    Diagnostic, PpOptions, Severity, SourceMap, Span, parse_expression,
};
use serde::{Deserialize, Serialize};

use super::module::Ovr;
use super::types::Ty;
use super::{ElabOptions, Elaborator, ResourceLimits, Symbol, TVal};
use crate::{Sources, bits, ingest};

/// Schema identifier for serialized module-interface reports.
pub const INTERFACE_SCHEMA: &str = "rustsys.module-interface.v1";

/// Maximum ports allowed in a single inspected module interface.
const MAX_INSPECT_PORTS: usize = 16_384;

/// Options controlling [`inspect_interface`].
#[derive(Debug, Clone, Default)]
pub struct InspectOptions {
    pub top: Option<String>,
    pub defines: Vec<(String, String)>,
    pub include_dirs: Vec<PathBuf>,
    pub params: Vec<(String, String)>,
    pub no_predefined_macros: bool,
    pub limits: ResourceLimits,
}

/// Direction of an elaborated RTL module port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortDirection {
    Input,
    Output,
    Inout,
}

fn convert_direction(d: Direction) -> Result<PortDirection, &'static str> {
    match d {
        Direction::Input => Ok(PortDirection::Input),
        Direction::Output => Ok(PortDirection::Output),
        Direction::Inout => Ok(PortDirection::Inout),
        Direction::Ref => Err("`ref` ports are not supported for mixed-signal import"),
    }
}

/// Supported mixed-signal port shape (scalar or 1-D packed vector with declared bounds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PortShape {
    Scalar,
    Packed { left: i64, right: i64 },
}

/// One elaborated port in module-header order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectedPort {
    pub name: String,
    pub direction: PortDirection,
    pub shape: PortShape,
    pub width: u32,
    pub signed: bool,
    pub file: String,
    pub line: u32,
    pub column: u32,
}

/// One elaborated module parameter (excluding `localparam`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectedParam {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_u64: Option<u64>,
    pub width: u32,
    pub signed: bool,
    pub overridden: bool,
}

/// Structured diagnostic emitted during interface inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectDiagnostic {
    pub code: String,
    pub severity: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

/// Deterministic JSON report returned by [`inspect_interface`] and `rustsys inspect-interface`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceReport {
    pub schema: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    pub params: Vec<InspectedParam>,
    pub ports: Vec<InspectedPort>,
    pub diagnostics: Vec<InspectDiagnostic>,
}

fn span_loc(sm: &SourceMap, span: Span) -> (String, u32, u32) {
    let f = sm.file(span.file);
    let (line, col) = f.line_col(span.start);
    (f.path.to_string_lossy().into_owned(), line, col)
}

fn convert_diag(sm: &SourceMap, d: &Diagnostic) -> InspectDiagnostic {
    let (file, line, column) = span_loc(sm, d.span);
    InspectDiagnostic {
        code: d.code.to_string(),
        severity: match d.severity {
            Severity::Error => "error".to_owned(),
            Severity::Warning => "warning".to_owned(),
            Severity::Note => "note".to_owned(),
        },
        file,
        line,
        column,
        message: d.message.clone(),
    }
}

fn classify_port_ty(ty: &Ty) -> Result<(PortShape, u32, bool), String> {
    match ty {
        Ty::Bit { signed } => Ok((PortShape::Scalar, 1, *signed)),
        Ty::Vector {
            elem,
            range,
            signed,
        } => match elem.as_ref() {
            Ty::Bit { .. } => Ok((
                PortShape::Packed {
                    left: range.left,
                    right: range.right,
                },
                range.len(),
                *signed,
            )),
            _ => Err(
                "multi-dimensional packed vector ports are not yet supported for mixed-signal import"
                    .to_owned(),
            ),
        },
        Ty::Enum { base, .. } => classify_port_ty(base),
        Ty::Unpacked { .. } => {
            Err("unpacked array ports are not supported for mixed-signal import".to_owned())
        }
        Ty::Struct { .. } => Err(
            "struct/union aggregate ports are not yet supported for mixed-signal import".to_owned(),
        ),
    }
}

fn eval_param_value(tv: &TVal) -> (Option<i64>, Option<u64>, u32, bool) {
    match tv {
        TVal::Packed(bv, ty) => {
            let signed = ty.is_signed();
            let width = bv.len() as u32;
            (
                bits::const_i64(bv, signed),
                bits::const_u64(bv),
                width,
                signed,
            )
        }
        TVal::Unpacked(_, ty) => (None, None, ty.width(), ty.is_signed()),
    }
}

/// Inspect the elaborated port & parameter interface of a SystemVerilog / Verilog module.
#[must_use]
pub fn inspect_interface(src: &Sources, opts: &InspectOptions) -> InterfaceReport {
    let mut sm = SourceMap::new();
    let mut defines = Vec::new();
    if !opts.no_predefined_macros {
        defines.push(("SYNTHESIS".to_owned(), String::new()));
    }
    defines.extend(opts.defines.iter().cloned());
    let pp = PpOptions {
        include_dirs: opts.include_dirs.clone(),
        defines,
    };
    let (rtl, mut raw_diags) = ingest::sv::read(&mut sm, src, pp);
    if raw_diags.iter().any(Diagnostic::is_error) {
        return InterfaceReport {
            schema: INTERFACE_SCHEMA.to_owned(),
            ok: false,
            module: opts.top.clone(),
            params: Vec::new(),
            ports: Vec::new(),
            diagnostics: raw_diags.iter().map(|d| convert_diag(&sm, d)).collect(),
        };
    }

    let mut parsed_params = Vec::with_capacity(opts.params.len());
    let mut overridden_names = BTreeSet::new();
    for (name, text) in &opts.params {
        match parse_expression(&mut sm, &format!("<-P {name}>"), text) {
            Ok(expr) => {
                overridden_names.insert(name.clone());
                parsed_params.push((name.clone(), expr));
            }
            Err(d) => {
                raw_diags.push(d);
                return InterfaceReport {
                    schema: INTERFACE_SCHEMA.to_owned(),
                    ok: false,
                    module: opts.top.clone(),
                    params: Vec::new(),
                    ports: Vec::new(),
                    diagnostics: raw_diags.iter().map(|d| convert_diag(&sm, d)).collect(),
                };
            }
        }
    }

    let eopts = ElabOptions {
        top: opts.top.clone(),
        params: parsed_params,
        ..ElabOptions::default()
    };

    let mut e = Elaborator::new(&sm, &rtl.units);
    e.defparam_syntax = Some(&rtl.defparams);
    e.limits = opts.limits;

    let mut step = || -> Result<(String, Vec<InspectedParam>, Vec<InspectedPort>), Diagnostic> {
        for u in &rtl.units {
            for it in &u.items {
                match it {
                    Item::Package(p) => e.elab_package(p)?,
                    Item::Decl(d) => {
                        let scope = e.unit_scope;
                        e.decl_item(scope, d, false, None)?;
                    }
                    Item::Unsupported { what, span } => {
                        return Err(e.err(
                            "S0103",
                            *span,
                            format!("'{what}' is not supported for interface inspection"),
                        ));
                    }
                    Item::Module(_) => {}
                }
            }
        }
        let top = e.choose_top(eopts.top.as_deref())?;
        let m = e.modules[&top];
        if m.kind != rusteda_formats::verilog::ast::UnitKind::Module {
            return Err(e.err("S0103", m.name.span, "the top unit must be a module"));
        }
        // Mark top opaque so elab_module resolves packages, params, and ANSI/non-ANSI ports
        // cleanly without lowering behavioral statements.
        e.opaque_cells.insert(m.name.name.clone());
        e.top_name = top.clone();
        let scope = e.new_scope(e.unit_scope, String::new());
        e.top_scope = scope;
        let ovr: Vec<(String, Ovr<'_>)> = eopts
            .params
            .iter()
            .map(|(n, expr)| (n.clone(), Ovr::Expr(expr)))
            .collect();
        let port_infos = e.elab_module(scope, m, ovr, None)?;
        if port_infos.len() > MAX_INSPECT_PORTS {
            return Err(e.err(
                "S0398",
                m.name.span,
                format!(
                    "module '{top}' has {} ports, exceeding inspection limit {MAX_INSPECT_PORTS}",
                    port_infos.len()
                ),
            ));
        }

        // Collect declared non-local parameters in declaration order.
        let mut param_names = Vec::new();
        for p in &m.params {
            if !p.local
                && let ParamKind::Value { name, .. } = &p.kind
            {
                param_names.push(name.name.clone());
            }
        }
        if m.params.is_empty() {
            for it in &m.items {
                if let ModuleItem::Param(ps) = it {
                    for p in ps {
                        if !p.local
                            && let ParamKind::Value { name, .. } = &p.kind
                        {
                            param_names.push(name.name.clone());
                        }
                    }
                }
            }
        }
        let mut params = Vec::with_capacity(param_names.len());
        for pname in param_names {
            if let Some(Symbol::Const(tv)) = e.scopes[scope].names.get(&pname) {
                let (value, value_u64, width, signed) = eval_param_value(tv);
                params.push(InspectedParam {
                    overridden: overridden_names.contains(&pname),
                    name: pname,
                    value,
                    value_u64,
                    width,
                    signed,
                });
            }
        }

        let mut ports = Vec::with_capacity(port_infos.len());
        for pi in port_infos {
            let Some(sig_id) = pi.sig else {
                return Err(e.err(
                    "S0137",
                    pi.span,
                    format!(
                        "port '{}' is an interface/modport port, which is unsupported at top level",
                        pi.name
                    ),
                ));
            };
            let direction = convert_direction(pi.dir)
                .map_err(|msg| e.err("S0137", pi.span, format!("port '{}': {msg}", pi.name)))?;
            let sig = &e.signals[sig_id as usize];
            let (shape, width, signed) = classify_port_ty(&sig.ty)
                .map_err(|msg| e.err("S0137", pi.span, format!("port '{}': {msg}", pi.name)))?;
            let (file, line, column) = span_loc(&sm, pi.span);
            ports.push(InspectedPort {
                name: pi.name,
                direction,
                shape,
                width,
                signed,
                file,
                line,
                column,
            });
        }
        Ok((top, params, ports))
    };

    let outcome = step();
    let mut diagnostics: Vec<InspectDiagnostic> =
        raw_diags.iter().map(|d| convert_diag(&sm, d)).collect();
    diagnostics.extend(e.diags.iter().map(|d| convert_diag(&sm, d)));

    match outcome {
        Ok((module, params, ports)) if !diagnostics.iter().any(|d| d.severity == "error") => {
            InterfaceReport {
                schema: INTERFACE_SCHEMA.to_owned(),
                ok: true,
                module: Some(module),
                params,
                ports,
                diagnostics,
            }
        }
        Ok((module, _, _)) => InterfaceReport {
            schema: INTERFACE_SCHEMA.to_owned(),
            ok: false,
            module: Some(module),
            params: Vec::new(),
            ports: Vec::new(),
            diagnostics,
        },
        Err(d) => {
            diagnostics.push(convert_diag(&sm, &d));
            InterfaceReport {
                schema: INTERFACE_SCHEMA.to_owned(),
                ok: false,
                module: opts.top.clone(),
                params: Vec::new(),
                ports: Vec::new(),
                diagnostics,
            }
        }
    }
}
