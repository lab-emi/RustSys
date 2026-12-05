// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Source-level lint, independent of synthesis optimization and mapping.

#![deny(unsafe_code)]

mod analyze;
mod widths;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::PathBuf;
use std::time::Instant;

use rusteda_formats::verilog::ast::{Item, Module, UnitKind};
use rusteda_formats::verilog::{PpOptions, SourceMap, Span, read_texts};
use serde::Serialize;

use crate::Sources;

/// Bounds for source analysis and its diagnostics.
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    pub source_bytes: usize,
    pub diagnostics: usize,
    pub dependency_edges: usize,
    pub generate_iterations: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            source_bytes: 8 << 20,
            diagnostics: 16_384,
            dependency_edges: 1 << 20,
            generate_iterations: 16_384,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub top: Option<String>,
    pub strict: bool,
    pub deny: Vec<String>,
    pub allow: Vec<String>,
    pub limits: ResourceLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub rule: &'static str,
    pub severity: Severity,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    pub errors: usize,
    pub warnings: usize,
    pub modules: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub ok: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub summary: Summary,
    pub wall_ms: u128,
}

#[derive(Clone, Copy)]
struct Rule(&'static str, &'static str, Severity);

const SOURCE: Rule = Rule("L000", "SOURCE", Severity::Error);
const LIMIT: Rule = Rule("L000", "RESOURCE_LIMIT", Severity::Error);
const TIMING: Rule = Rule("L001", "TIMING_CONSTRUCT", Severity::Warning);
const LATCH: Rule = Rule("L002", "UNINTENDED_LATCH", Severity::Warning);
const SENSITIVITY: Rule = Rule("L003", "INCOMPLETE_SENSITIVITY", Severity::Warning);
const BLOCKING: Rule = Rule("L004", "BLOCKING_IN_SEQ", Severity::Warning);
const NONBLOCKING: Rule = Rule("L005", "NONBLOCKING_IN_COMB", Severity::Warning);
const WIDTH: Rule = Rule("L006", "WIDTH_MISMATCH", Severity::Warning);
const MULTI: Rule = Rule("L007", "MULTI_DRIVER", Severity::Error);
const UNDRIVEN: Rule = Rule("L008", "UNDRIVEN_NET", Severity::Warning);
const LOOP: Rule = Rule("L009", "COMB_LOOP", Severity::Error);
const UNUSED: Rule = Rule("L010", "UNUSED_SIGNAL", Severity::Warning);
const CASE_INCOMPLETE: Rule = Rule("L011", "CASE_INCOMPLETE", Severity::Warning);
const CASE_OVERLAP: Rule = Rule("L011", "CASE_OVERLAP", Severity::Warning);
const RULES: &[Rule] = &[
    TIMING,
    LATCH,
    SENSITIVITY,
    BLOCKING,
    NONBLOCKING,
    WIDTH,
    MULTI,
    UNDRIVEN,
    LOOP,
    UNUSED,
    CASE_INCOMPLETE,
    CASE_OVERLAP,
];

impl Rule {
    fn matches(self, name: &str) -> bool {
        self.0.eq_ignore_ascii_case(name) || self.1.eq_ignore_ascii_case(name)
    }
}

struct Findings<'a> {
    sources: &'a SourceMap,
    options: &'a Options,
    diagnostics: Vec<Diagnostic>,
    limited: bool,
}

impl Findings<'_> {
    fn add(&mut self, rule: Rule, span: Span, message: impl Into<String>) {
        if rule.0 != SOURCE.0 && self.options.allow.iter().any(|name| rule.matches(name)) {
            return;
        }
        if self.diagnostics.len() >= self.options.limits.diagnostics && rule.1 != LIMIT.1 {
            if !self.limited {
                self.limited = true;
                self.add(LIMIT, span, "lint diagnostic budget reached");
            }
            return;
        }
        let severity = if self.options.deny.iter().any(|name| rule.matches(name)) {
            Severity::Error
        } else {
            rule.2
        };
        let (file, line, column) = self.sources.get(span.file).map_or_else(
            || (String::new(), 1, 1),
            |file| {
                let (line, column) = file.line_col(span.start);
                (file.path.display().to_string(), line, column)
            },
        );
        self.diagnostics.push(Diagnostic {
            code: rule.0,
            rule: rule.1,
            severity,
            file,
            line,
            column,
            message: message.into(),
        });
    }

    fn finish(mut self, modules: usize, start: Instant) -> Report {
        self.diagnostics.sort_by(|a, b| {
            (&a.file, a.line, a.column, a.code, a.rule, &a.message)
                .cmp(&(&b.file, b.line, b.column, b.code, b.rule, &b.message))
        });
        self.diagnostics.dedup_by(|a, b| {
            a.file == b.file
                && a.line == b.line
                && a.column == b.column
                && a.rule == b.rule
                && a.message == b.message
        });
        let errors = self
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        let warnings = self.diagnostics.len() - errors;
        Report {
            schema: "rusteda.v1",
            ok: errors == 0 && (!self.options.strict || warnings == 0),
            diagnostics: self.diagnostics,
            summary: Summary {
                errors,
                warnings,
                modules,
            },
            wall_ms: start.elapsed().as_millis(),
        }
    }
}

fn texts(src: &Sources, limit: usize) -> Result<Vec<(String, String)>, (Rule, String)> {
    let mut left = limit;
    let exhausted = || {
        (
            LIMIT,
            format!("lint source byte budget reached ({limit} bytes)"),
        )
    };
    match src {
        Sources::Files(paths) => paths
            .iter()
            .map(|path| {
                let message = |e| (SOURCE, format!("cannot read {}: {e}", path.display()));
                let mut reader = std::fs::File::open(path)
                    .map_err(message)?
                    .take((left as u64).saturating_add(1));
                let mut source = String::new();
                reader.read_to_string(&mut source).map_err(message)?;
                left = left.checked_sub(source.len()).ok_or_else(exhausted)?;
                Ok((path.display().to_string(), source))
            })
            .collect(),
        Sources::Texts(texts) => {
            for (_, text) in texts {
                left = left.checked_sub(text.len()).ok_or_else(exhausted)?;
            }
            Ok(texts.clone())
        }
    }
}

/// Lints all modules, or the named top and modules reachable through its instances.
pub fn lint(src: &Sources, options: &Options) -> Report {
    let start = Instant::now();
    let mut sources = SourceMap::new();
    let input = match texts(src, options.limits.source_bytes) {
        Ok(input) => input,
        Err((rule, message)) => {
            let mut findings = Findings {
                sources: &sources,
                options,
                diagnostics: Vec::new(),
                limited: false,
            };
            findings.add(rule, Span::default(), message);
            return findings.finish(0, start);
        }
    };
    let refs: Vec<_> = input
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    let pp = PpOptions {
        include_dirs: input
            .iter()
            .filter_map(|(name, _)| {
                PathBuf::from(name)
                    .parent()
                    .map(std::path::Path::to_path_buf)
            })
            .collect(),
        defines: vec![("SYNTHESIS".into(), String::new())],
    };
    let (units, parse) = read_texts(&mut sources, &refs, pp);
    let mut findings = Findings {
        sources: &sources,
        options,
        diagnostics: Vec::new(),
        limited: false,
    };
    for name in options.deny.iter().chain(&options.allow) {
        if !RULES.iter().any(|rule| rule.matches(name)) {
            findings.add(
                SOURCE,
                Span::default(),
                format!("unknown lint rule '{name}'"),
            );
        }
    }
    for d in parse {
        let rule = if d.is_error() {
            SOURCE
        } else {
            Rule(SOURCE.0, SOURCE.1, Severity::Warning)
        };
        findings.add(rule, d.span, d.message);
    }
    let mut modules = BTreeMap::new();
    for item in units.iter().flat_map(|u| &u.items) {
        if let Item::Module(module) = item
            && matches!(module.kind, UnitKind::Module | UnitKind::Interface)
        {
            if modules
                .insert(module.name.name.as_str(), module.as_ref())
                .is_some()
            {
                findings.add(
                    SOURCE,
                    module.name.span,
                    format!("duplicate definition of '{}'", module.name.name),
                );
            }
        }
    }
    let filter = if let Some(top) = &options.top {
        if !modules.contains_key(top.as_str()) {
            findings.add(
                SOURCE,
                Span::default(),
                format!("top module '{top}' is missing"),
            );
            return findings.finish(0, start);
        }
        Some(reachable(top, &modules))
    } else {
        None
    };
    let mut checked = 0;
    for (&name, module) in &modules {
        if filter.as_ref().is_none_or(|names| names.contains(name)) {
            analyze::module(module, &modules, &mut findings);
            checked += 1;
        }
    }
    findings.finish(checked, start)
}

fn reachable<'m>(top: &'m str, modules: &BTreeMap<&str, &'m Module>) -> BTreeSet<&'m str> {
    use rusteda_formats::verilog::ast::ModuleItem;
    let mut reached = BTreeSet::new();
    let mut pending = vec![top];
    while let Some(name) = pending.pop() {
        if !reached.insert(name) {
            continue;
        }
        let Some(module) = modules.get(name) else {
            continue;
        };
        let mut blocks = vec![module.items.as_slice()];
        while let Some(items) = blocks.pop() {
            for item in items {
                match item {
                    ModuleItem::Instance(i) => pending.push(i.module.name.as_str()),
                    ModuleItem::GenRegion(items, _) => blocks.push(items),
                    ModuleItem::GenBlock(b) => blocks.push(&b.items),
                    ModuleItem::GenFor(g) => blocks.push(&g.body.items),
                    ModuleItem::GenIf(g) => {
                        blocks.push(&g.then.items);
                        if let Some(b) = &g.els {
                            blocks.push(&b.items);
                        }
                    }
                    ModuleItem::GenCase(g) => {
                        blocks.extend(g.items.iter().map(|(_, b)| b.items.as_slice()))
                    }
                    _ => {}
                }
            }
        }
    }
    reached
}
