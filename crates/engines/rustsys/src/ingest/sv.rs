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
    pub(crate) sram_uses: Option<SramUses>,
}

/// Count identifier tokens in each module and collect hierarchical member names. This is a
/// conservative use check, including references in initializers, macro expansions, and syntax
/// ignored by the normal elaborator. Declarations and unrelated names can only add to the count.
#[derive(Debug, Default)]
pub(crate) struct SramUses {
    counts: FxHashMap<String, FxHashMap<String, usize>>,
    members: rustc_hash::FxHashSet<String>,
    untracked: rustc_hash::FxHashSet<String>,
}

impl SramUses {
    pub(crate) fn only_uses(&self, module: &str, name: &str, expected: usize) -> bool {
        !self.members.contains(name)
            && !self.untracked.contains(module)
            && self.counts.get(module).and_then(|m| m.get(name)) == Some(&expected)
    }

    fn record(&mut self, tokens: &[Token]) {
        fn identifier(tok: &Tok) -> Option<&str> {
            match tok {
                Tok::Ident(name) | Tok::EscIdent(name) => Some(name),
                _ => None,
            }
        }

        let mut module = None;
        let mut after_dot = false;
        for (i, token) in tokens.iter().enumerate() {
            match &token.tok {
                Tok::Kw("module" | "macromodule" | "interface" | "program") if module.is_none() => {
                    module = tokens[i + 1..]
                        .iter()
                        .find(|t| !matches!(t.tok, Tok::Kw("static" | "automatic")))
                        .and_then(|t| identifier(&t.tok));
                    if let Some(module) = module {
                        self.counts.entry(module.into()).or_default();
                    }
                }
                Tok::Kw("endmodule" | "endinterface" | "endprogram") => module = None,
                Tok::Op(".*") | Tok::Op("*") if after_dot || token.tok == Tok::Op(".*") => {
                    if let Some(module) = module {
                        self.untracked.insert(module.into());
                    }
                }
                // The parser discards intra-assignment timing controls.
                Tok::Op("#" | "@")
                    if i != 0 && matches!(tokens[i - 1].tok, Tok::Op("=" | "<=")) =>
                {
                    if let Some(module) = module {
                        self.untracked.insert(module.into());
                    }
                }
                tok => {
                    if let Some(name) = identifier(tok) {
                        if let Some(module) = module {
                            let counts = self.counts.get_mut(module).unwrap();
                            if let Some(count) = counts.get_mut(name) {
                                *count += 1;
                            } else {
                                counts.insert(name.into(), 1);
                            }
                        }
                        if after_dot {
                            self.members.insert(name.into());
                        }
                    }
                }
            }
            after_dot = token.tok == Tok::Op(".");
        }
    }
}

/// Uses one preprocessor across files, including definitions and included sources.
pub fn read(
    sm: &mut SourceMap,
    sources: &Sources,
    options: PpOptions,
) -> (Parsed, Vec<Diagnostic>) {
    read_with_sram_uses(sm, sources, options, false)
}

pub(crate) fn read_with_sram_uses(
    sm: &mut SourceMap,
    sources: &Sources,
    options: PpOptions,
    infer_sram: bool,
) -> (Parsed, Vec<Diagnostic>) {
    let mut result = Parsed {
        sram_uses: infer_sram.then(SramUses::default),
        ..Parsed::default()
    };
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
            if let Some(uses) = &mut result.sram_uses {
                uses.record(&tokens);
            }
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
