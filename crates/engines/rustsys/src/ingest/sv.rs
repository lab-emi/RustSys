// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Native SV preprocessing with expressions retained for hierarchical `defparam` overrides.

#![deny(unsafe_code)]

use rustc_hash::FxHashMap;
use rusteda_formats::verilog::{
    Diagnostic, PpOptions, Preprocessor, SourceMap, Span,
    ast::{ContAssign, Item, ModuleItem, SourceUnit},
    lex::{Cursor, Raw},
    parse_tokens,
    token::{Tok, Token},
};

use crate::Sources;

/// The pinned parser preserves a `defparam`'s span. The companion map retains the
/// expressions from its preprocessed tokens, with their original file locations.
#[derive(Debug, Default)]
pub struct Parsed {
    pub units: Vec<SourceUnit>,
    pub(crate) defparams: FxHashMap<Span, Vec<ContAssign>>,
}

/// Uses one preprocessor across files, including definitions and included sources.
pub fn read(
    sm: &mut SourceMap,
    sources: &Sources,
    options: PpOptions,
) -> (Parsed, Vec<Diagnostic>) {
    let mut result = Parsed::default();
    let mut diagnostics = Vec::new();
    let mut pp = Preprocessor::new(options);
    let len = match sources {
        Sources::Files(v) => v.len(),
        Sources::Texts(v) => v.len(),
    };
    for i in 0..len {
        let id = match sources {
            Sources::Files(v) => match sm.load(&v[i]) {
                Ok(id) => id,
                Err(error) => {
                    diagnostics.push(Diagnostic::error(
                        "V0002",
                        Span::default(),
                        format!("cannot read '{}': {error}", v[i].display()),
                    ));
                    break;
                }
            },
            Sources::Texts(v) => sm.add(&v[i].0, v[i].1.as_str()),
        };
        let tokens = pp.run(sm, id);
        let failed = pp.diags.iter().any(Diagnostic::is_error);
        diagnostics.append(&mut pp.diags);
        if failed {
            break;
        }
        match parse_tokens(&tokens).and_then(|unit| {
            capture(&tokens, &mut result.defparams)?;
            Ok(unit)
        }) {
            Ok(unit) => result.units.push(unit),
            Err(error) => {
                diagnostics.push(error);
                break;
            }
        }
    }
    (result, diagnostics)
}

fn capture(tokens: &[Token], map: &mut FxHashMap<Span, Vec<ContAssign>>) -> Result<(), Diagnostic> {
    let mut iter = tokens.iter().enumerate();
    while let Some((start, t)) = iter.next() {
        if t.tok != Tok::Kw("defparam") {
            continue;
        }
        let mut depth = 0usize;
        let end = loop {
            let (i, token) = iter
                .next()
                .ok_or_else(|| Diagnostic::error("S0122", t.span, "unterminated defparam"))?;
            match token.tok {
                Tok::Op("(" | "[" | "{") | Tok::TickBrace => depth += 1,
                Tok::Op(")" | "]" | "}") => depth = depth.saturating_sub(1),
                Tok::Op(";") if depth == 0 => break i,
                _ => {}
            }
        };
        let span = t.span.to(tokens[end].span);
        let assignments = parse_assignments(&tokens[start + 1..=end], span)?;
        if map.insert(span, assignments).is_some() {
            return Err(Diagnostic::error(
                "S0122",
                span,
                "multiple defparam declarations have the same expansion span",
            ));
        }
    }
    Ok(())
}

// A defparam's grammar after the keyword is a list of path/expression pairs,
// the same grammar as continuous assignments. Parsing it in a temporary syntax
// unit retains expression and pathname spans without reparsing the source text.
fn parse_assignments(body: &[Token], span: Span) -> Result<Vec<ContAssign>, Diagnostic> {
    let token = |tok| Token { tok, span };
    let mut tokens = vec![
        token(Tok::Kw("module")),
        token(Tok::Ident("__rustsys_defparam".into())),
        token(Tok::Op(";")),
        token(Tok::Kw("assign")),
    ];
    tokens.extend_from_slice(body);
    tokens.extend([token(Tok::Kw("endmodule")), token(Tok::Eof)]);
    let mut unit = parse_tokens(&tokens)
        .map_err(|error| Diagnostic::error("S0122", error.span, error.message))?;
    if let Some(Item::Module(mut m)) = unit.items.pop()
        && let Some(ModuleItem::Assign(assignments)) = m.items.pop()
    {
        return Ok(assignments);
    }
    Err(Diagnostic::error(
        "S0122",
        span,
        "invalid defparam assignment",
    ))
}

/// Direct AST clients can elaborate an unpreprocessed `defparam` using its span.
pub(crate) fn from_span(sm: &SourceMap, span: Span) -> Result<Vec<ContAssign>, Diagnostic> {
    let mut cursor = Cursor::new(sm.snippet(span).into(), span.file, None);
    let mut tokens = Vec::new();
    loop {
        match cursor.next_raw() {
            Ok(Raw::Token(mut t)) => {
                t.span.start += span.start;
                t.span.end += span.start;
                if t.tok != Tok::Kw("defparam") {
                    tokens.push(t);
                }
            }
            Ok(Raw::Eof) => break,
            _ => {
                return Err(Diagnostic::error(
                    "S0122",
                    span,
                    "defparam tokens are unavailable; elaborate the preprocessed source",
                ));
            }
        }
    }
    parse_assignments(&tokens, span)
}
