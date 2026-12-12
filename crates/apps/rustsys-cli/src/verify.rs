// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Standalone RTL lint and equivalence commands.

#![deny(unsafe_code)]

use std::fmt::Write;
use std::process::ExitCode;

use rustsys::view::{Sources, lint};

use crate::{Globals, args::LintArgs, out};

pub(crate) fn lint(g: &Globals, args: &LintArgs, format_json: bool) -> ExitCode {
    let options = lint::Options {
        top: args.top.clone(),
        strict: args.strict,
        deny: args.deny.clone(),
        allow: args.allow.clone(),
        ..Default::default()
    };
    let report = lint::lint(&Sources::Files(args.files.clone()), &options);
    let output = if args.json || format_json {
        json(&report)
    } else {
        let mut text = String::new();
        for d in &report.diagnostics {
            let severity = match d.severity {
                lint::Severity::Error => "error",
                lint::Severity::Warning => "warning",
            };
            let _ = writeln!(
                text,
                "{severity}[{}] {}:{}:{}: {} ({})",
                d.code, d.file, d.line, d.column, d.message, d.rule
            );
        }
        let _ = writeln!(
            text,
            "{} error(s), {} warning(s)",
            report.summary.errors, report.summary.warnings
        );
        Ok(text)
    };
    finish(g, "rustsys lint", output, if report.ok { 0 } else { 1 })
}

fn json(report: &impl serde::Serialize) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(report).map(|mut text| {
        text.push('\n');
        text
    })
}

fn finish(
    g: &Globals,
    command: &'static str,
    output: Result<String, serde_json::Error>,
    status: u8,
) -> ExitCode {
    let printed = output
        .map_err(|e| rusteda_core::job::Diag::error("A0001", e.to_string()))
        .and_then(|text| out::stdout(text.as_bytes()));
    match printed {
        Ok(()) => ExitCode::from(status),
        Err(d) => {
            g.err(command).diag(&d);
            ExitCode::from(1)
        }
    }
}

pub(crate) fn lec(g: &Globals, args: &crate::args::LecArgs, format_json: bool) -> ExitCode {
    let options = rustsys_lec::Options {
        gold: args.gold.clone(),
        gate: args.gate.clone(),
        libs: args.libs.clone(),
        include_dirs: args.include.clone(),
        defines: crate::proto::job::split_kv(&args.define),
        blackboxes: args.blackboxes.clone(),
        top: args.top.clone(),
        assume_full_case: args.assume_full_case,
        limits: rustsys_lec::ResourceLimits {
            max_conflicts: args.max_conflicts,
            timeout: std::time::Duration::from_secs(args.timeout_secs),
            ..Default::default()
        },
    };
    let report = rustsys_lec::check(&options);
    let output = if args.json || format_json {
        json(&report)
    } else {
        let mut text = format!("{}\n", report.status.as_str());
        if let (Some(code), Some(message)) = (report.code, report.message) {
            let _ = writeln!(text, "[{code}] {message}");
        }
        if let Some(cex) = report.cex {
            let _ = writeln!(text, "{} {}", cex.kind, cex.bit);
            for (name, value) in cex.inputs {
                let _ = writeln!(text, "  {name}={}", u8::from(value));
            }
        }
        Ok(text)
    };
    let status = match report.status {
        rustsys_lec::Status::Equivalent => 0,
        rustsys_lec::Status::NotEquivalent => 1,
        rustsys_lec::Status::Unverified => 2,
    };
    finish(g, "rustsys lec", output, status)
}

pub(crate) fn inspect_interface(
    g: &Globals,
    args: &crate::args::InspectInterfaceArgs,
    format_json: bool,
) -> ExitCode {
    use rustsys::view::inspect;

    let mut params = Vec::with_capacity(args.param.len());
    for raw in &args.param {
        let Some((k, v)) = raw.split_once('=') else {
            g.err("rustsys inspect-interface")
                .diag(&rusteda_core::job::Diag::error(
                    "A0003",
                    format!("invalid --param '{raw}': expected NAME=EXPR"),
                ));
            return ExitCode::from(2);
        };
        params.push((k.trim().to_owned(), v.trim().to_owned()));
    }
    let options = inspect::InspectOptions {
        top: args.top.clone(),
        defines: crate::proto::job::split_kv(&args.define),
        include_dirs: args.include.clone(),
        params,
        no_predefined_macros: args.no_predefined_macros,
        ..Default::default()
    };
    let report = inspect::inspect_interface(&Sources::Files(args.files.clone()), &options);
    let output = if args.json || format_json {
        json(&report)
    } else {
        let mut text = String::new();
        if let Some(m) = &report.module {
            let _ = writeln!(
                text,
                "module {m} ({} ports, {} params)",
                report.ports.len(),
                report.params.len()
            );
        }
        for p in &report.params {
            let val = p.value.map_or_else(|| "?".to_owned(), |v| v.to_string());
            let _ = writeln!(
                text,
                "  param {} = {} (w={}, signed={})",
                p.name, val, p.width, p.signed
            );
        }
        for port in &report.ports {
            let shape = match port.shape {
                inspect::PortShape::Scalar => "scalar".to_owned(),
                inspect::PortShape::Packed { left, right } => format!("[{left}:{right}]"),
            };
            let dir = match port.direction {
                inspect::PortDirection::Input => "input",
                inspect::PortDirection::Output => "output",
                inspect::PortDirection::Inout => "inout",
            };
            let sign = if port.signed { " signed" } else { "" };
            let _ = writeln!(
                text,
                "  {dir}{sign} {shape} {} (w={})",
                port.name, port.width
            );
        }
        for d in &report.diagnostics {
            let _ = writeln!(
                text,
                "{}[{}] {}:{}:{}: {}",
                d.severity, d.code, d.file, d.line, d.column, d.message
            );
        }
        Ok(text)
    };
    finish(
        g,
        "rustsys inspect-interface",
        output,
        if report.ok { 0 } else { 2 },
    )
}
