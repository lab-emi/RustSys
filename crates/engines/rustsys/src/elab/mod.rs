// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Elaboration: parameters, types, hierarchy flattening and symbolic execution of procedures
//! into a bit-level AIG with state elements (SYNTH-REQ-01xx, -02xx, -03xx).

mod aligned;
mod call;
mod case;
mod defparam;
mod drive;
mod expr;
mod hier;
pub mod inspect;
mod interface;
mod merge;
mod module;
mod pattern;
mod process;
mod resolve;
mod select;
mod sizing;
mod sram;
mod stmt;
pub mod types;
mod wildcards;

use std::rc::Rc;

use rustc_hash::FxHashMap;
use rusteda_formats::verilog::ast::{self, Expr, ExprKind, FunctionDecl, Item, TaskDecl};
use rusteda_formats::verilog::{Diagnostic, SourceMap, Span};

use crate::aig::{Aig, Lit};
use crate::bits::Bv;
pub use inspect::{
    INTERFACE_SCHEMA, InspectDiagnostic, InspectOptions, InspectedParam, InspectedPort,
    InterfaceReport, PortDirection, PortShape, inspect_interface,
};
pub use resolve::{Design, OpaqueInstance, OpaquePort, Port, State, StateKind};
use types::{Range, Ty};

pub type ScopeId = usize;
pub type SigId = u32;
pub type LocalId = u32;
pub type ProcId = u32;

pub(crate) type EResult<T> = Result<T, Diagnostic>;

/// A typed value: packed bits or unpacked elements (position order, left bound first).
#[derive(Debug, Clone, PartialEq)]
pub enum TVal {
    Packed(Bv, Ty),
    Unpacked(Vec<Bv>, Ty),
}

impl TVal {
    pub fn ty(&self) -> &Ty {
        match self {
            TVal::Packed(_, t) | TVal::Unpacked(_, t) => t,
        }
    }
}

/// Function definition and the scope it was declared in.
#[derive(Debug)]
pub struct FuncDef<'a> {
    pub decl: &'a FunctionDecl,
    pub scope: ScopeId,
}

#[derive(Debug)]
pub struct TaskDef<'a> {
    pub decl: &'a TaskDecl,
    pub scope: ScopeId,
}

/// Names visible in a scope.
#[derive(Debug, Clone)]
pub enum Symbol<'a> {
    Signal(SigId),
    Local(LocalId),
    /// Parameter, local parameter, enumeration constant or bound genvar.
    Const(Rc<TVal>),
    Type(Ty),
    Func(Rc<FuncDef<'a>>),
    Task(Rc<TaskDef<'a>>),
    /// Declared genvar that is not bound to a value (outside its loop).
    Genvar,
    /// Named generate block or instance.
    Scope(ScopeId),
    /// A specific interface instance and, for a typed port, its selected modport.
    Interface(ScopeId, Option<String>),
}

#[derive(Debug, Default)]
pub struct Scope<'a> {
    pub parent: Option<ScopeId>,
    pub names: FxHashMap<String, Symbol<'a>>,
    pub imports: Vec<(String, Option<String>)>,
    /// Hierarchical path of the scope (empty for the top module and packages).
    pub path: String,
    /// Number of generate constructs seen, for `genblk<n>` names (SYNTH-REQ-0123).
    pub gen_count: u32,
    /// Generate-loop iteration scopes by genvar value.
    pub iterations: FxHashMap<i64, ScopeId>,
    pub nettype_none: bool,
    /// Package name for package scopes.
    pub package: Option<String>,
    /// Module name for an elaborated module-instance scope.
    pub module: Option<String>,
    pub(crate) is_interface: bool,
    pub(crate) interface_range: Option<Range>,
    pub(crate) modports: FxHashMap<String, &'a ast::Modport>,
}

/// A net or variable of the flattened design.
#[derive(Debug, Clone)]
pub struct Signal {
    pub name: String,
    pub ty: Ty,
    pub elem_ty: Ty,
    pub dims: Vec<Range>,
    pub elem_width: u32,
    pub n_elems: u32,
    /// Placeholder literal of every bit, element-major.
    pub ph: Vec<Lit>,
    /// Driver of every bit.
    pub drivers: Vec<Option<(Lit, ProcId)>>,
    pub is_net: bool,
    pub span: Span,
}

/// An automatic variable.
#[derive(Debug, Clone)]
pub struct LocalVar {
    pub name: String,
    pub ty: Ty,
}

/// A process (driver source) for diagnostics.
#[derive(Debug, Clone)]
pub struct ProcInfo {
    pub what: &'static str,
    pub span: Span,
}

/// A state bit recorded during elaboration (literals refer to the elaboration graph).
#[derive(Debug, Clone)]
pub struct StateRec {
    pub sig: SigId,
    pub elem: u32,
    pub bit: u32,
    pub latch: bool,
    pub q: Lit,
    pub d: Lit,
    pub clk: Lit,
    /// Asynchronous control (active-high condition, value).
    pub arst: Option<(Lit, bool)>,
    pub span: Span,
}

/// Key of a procedural variable element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VarRef {
    Sig(SigId),
    Local(LocalId),
}

pub type VarKey = (VarRef, u32);

/// Procedural environment (SYNTH-REQ-0210 to SYNTH-REQ-0216).
#[derive(Debug, Clone)]
pub struct Env {
    pub vals: FxHashMap<VarKey, Bv>,
    /// Per-bit condition under which a signal element was written by this procedure.
    pub assigned: FxHashMap<VarKey, Bv>,
    /// Pending nonblocking values and their per-bit written conditions.
    pub nba: FxHashMap<VarKey, (Bv, Bv)>,
    pub live: Lit,
    pub broke: Lit,
    pub continued: Lit,
    pub returned: Lit,
    /// Signals assigned with blocking assignments.
    pub blocking_sigs: FxHashMap<SigId, Span>,
    /// Signals assigned with nonblocking assignments.
    pub nba_sigs: FxHashMap<SigId, Span>,
}

impl Env {
    pub fn new() -> Env {
        Env {
            vals: FxHashMap::default(),
            assigned: FxHashMap::default(),
            nba: FxHashMap::default(),
            live: Lit::TRUE,
            broke: Lit::FALSE,
            continued: Lit::FALSE,
            returned: Lit::FALSE,
            blocking_sigs: FxHashMap::default(),
            nba_sigs: FxHashMap::default(),
        }
    }
}

impl Default for Env {
    fn default() -> Env {
        Env::new()
    }
}

/// Hard limits on the elaborated hierarchy and bit-level working graph.
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    pub hierarchy_scopes: usize,
    pub aig_nodes: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            hierarchy_scopes: 262_144,
            aig_nodes: 32_000_000,
        }
    }
}

/// Elaboration options.
#[derive(Debug, Clone, Copy)]
pub struct OpaqueLimits {
    /// Maximum number of retained hard macro instances.
    pub max_instances: usize,
    /// Maximum combined number of input and output bits across hard macros.
    pub max_pin_bits: usize,
}

impl Default for OpaqueLimits {
    fn default() -> Self {
        Self {
            max_instances: 4096,
            max_pin_bits: 65_536,
        }
    }
}

/// Elaboration options.
#[derive(Debug, Clone, Default)]
pub struct ElabOptions {
    /// Cells explicitly identified by the supplied technology library as
    /// opaque macros. Their declared ports become combinational cut points.
    pub opaque_cells: Vec<String>,
    pub opaque_limits: OpaqueLimits,
    /// Keep narrow variable-index reads as mux trees when the target library
    /// implements four-way muxes more cheaply than decoded product gates.
    pub prefer_narrow_muxes: bool,
    /// Decode dynamic part-selects whose windows cannot overlap (SYNTH-REQ-0419).
    pub aligned_selects: bool,
    /// Lower long arithmetic carry chains to a sparse parallel prefix.
    pub parallel_carry: bool,
    /// Reuse the sum XOR as the carry-transfer propagate signal.
    pub xor_carry: bool,
    /// Select carry blocks separately for each addition.
    pub carry_cost_weight: Option<f64>,
    /// Per wide-addition block widths in elaboration order; zero retains the default.
    pub carry_plan: Vec<usize>,
    /// Case statements marked complete take their last item as the default (SYNTH-REQ-0224).
    pub assume_full_case: bool,
    /// Case statements marked parallel merge their items without priority (SYNTH-REQ-0225).
    pub assume_parallel_case: bool,
    pub top: Option<String>,
    /// Top-level parameter overrides: name and parsed value expression.
    pub params: Vec<(String, Expr)>,
}

/// Elaboration state.
#[allow(missing_debug_implementations)]
pub struct Elaborator<'a> {
    pub sm: &'a SourceMap,
    pub aig: Aig,
    pub(crate) prefer_narrow_muxes: bool,
    pub(crate) aligned_selects: bool,
    pub diags: Vec<Diagnostic>,
    modules: FxHashMap<String, &'a ast::Module>,
    packages: FxHashMap<String, &'a ast::Package>,
    pub scopes: Vec<Scope<'a>>,
    unit_scope: ScopeId,
    package_scopes: FxHashMap<String, ScopeId>,
    pub signals: Vec<Signal>,
    pub placeholder_of: FxHashMap<u32, (SigId, u32)>,
    /// Large net-array reads whose implementation is chosen after all drivers are known.
    pub(crate) deferred_selects: Vec<select::DeferredSelect>,
    pub(crate) select_of: FxHashMap<u32, usize>,
    pub procs: Vec<ProcInfo>,
    pub states: Vec<StateRec>,
    defparam_syntax: Option<&'a FxHashMap<Span, Vec<ast::ContAssign>>>,
    pub(crate) defparams: FxHashMap<String, Vec<(String, module::ParamValueE, Span)>>,
    pending: Vec<hier::Pending<'a>>,
    pub(crate) hierarchy_scopes: usize,
    pub(crate) limits: ResourceLimits,
    pub(crate) opaque_cells: rustc_hash::FxHashSet<String>,
    pub(crate) opaque_instances: Vec<module::OpaqueBinding<'a>>,
    pub(crate) opaque_limits: OpaqueLimits,
    pub(crate) opaque_pin_bits: usize,
    sram_config: Option<(&'a crate::ingest::sv::SramUses, u64)>,
    var_inits: Vec<(SigId, Vec<Bv>, Span)>,
    pub locals: Vec<LocalVar>,
    pub env: Option<Env>,
    call_depth: usize,
    inst_depth: usize,
    /// Top-level ports in order: name, signal, is input.
    pub(crate) inout_sigs: rustc_hash::FxHashSet<SigId>,
    pub(crate) top_inouts: Vec<String>,
    pub top_ports: Vec<(String, SigId, bool)>,
    pub top_name: String,
    /// Scope of the top module (for absolute hierarchical references).
    pub(crate) top_scope: ScopeId,
    /// Kinds of ignored constructs already reported (SYNTH-REQ-0121).
    noted: Vec<&'static str>,
    /// Nesting depth of operands where `x`/`z` literal bits are wildcards (SYNTH-REQ-0201).
    pub(crate) wildcard: u32,
    /// Complete-case assumption (SYNTH-REQ-0224).
    pub(crate) assume_full_case: bool,
    /// Parallel-case assumption (SYNTH-REQ-0225).
    pub(crate) assume_parallel_case: bool,
    /// Literals already warned about for `z` bits (SYNTH-REQ-0217).
    z_warned: rustc_hash::FxHashSet<Span>,
    /// Exit accumulators of enclosing loops and subroutines.
    pub(crate) exits: Vec<stmt::Exits>,
    /// Return variable of each active function call.
    pub(crate) ret_stack: Vec<Option<LocalId>>,
    pub(crate) ret_scopes: Vec<ScopeId>,
    /// Names of module-level data declarations (non-ANSI port refinement).
    pub(crate) port_data_names: rustc_hash::FxHashSet<String>,
    /// Graph nodes of primary input bits.
    pub(crate) top_input_nodes: rustc_hash::FxHashSet<u32>,
    /// Opt-in phase/timing trace on standard error (`RUSTSYS_ELAB_TRACE`).
    pub(crate) trace: bool,
    /// Terms of the sums built so far, by result bits (SYNTH-REQ-0407).
    pub(crate) sums: FxHashMap<Bv, Rc<crate::bits::Sum>>,
}

/// Maximum module instance nesting.
const MAX_INSTANCE_DEPTH: usize = 256;
/// Maximum function call nesting (SYNTH-REQ-0132).
const MAX_CALL_DEPTH: usize = 256;

impl<'a> Elaborator<'a> {
    pub fn new(sm: &'a SourceMap, units: &'a [ast::SourceUnit]) -> Elaborator<'a> {
        let mut e = Elaborator {
            sm,
            aig: Aig::new(),
            prefer_narrow_muxes: false,
            aligned_selects: false,
            diags: Vec::new(),
            modules: FxHashMap::default(),
            packages: FxHashMap::default(),
            scopes: vec![Scope::default()],
            unit_scope: 0,
            package_scopes: FxHashMap::default(),
            signals: Vec::new(),
            placeholder_of: FxHashMap::default(),
            deferred_selects: Vec::new(),
            select_of: FxHashMap::default(),
            procs: Vec::new(),
            states: Vec::new(),
            defparam_syntax: None,
            defparams: FxHashMap::default(),
            pending: Vec::new(),
            hierarchy_scopes: 0,
            limits: ResourceLimits::default(),
            opaque_cells: Default::default(),
            opaque_instances: Vec::new(),
            opaque_limits: OpaqueLimits::default(),
            opaque_pin_bits: 0,
            sram_config: None,
            var_inits: Vec::new(),
            locals: Vec::new(),
            env: None,
            call_depth: 0,
            inst_depth: 0,
            inout_sigs: Default::default(),
            top_inouts: Vec::new(),
            top_ports: Vec::new(),
            top_name: String::new(),
            top_scope: 0,
            noted: Vec::new(),
            wildcard: 0,
            assume_full_case: false,
            assume_parallel_case: false,
            z_warned: Default::default(),
            sums: Default::default(),
            exits: Vec::new(),
            ret_stack: Vec::new(),
            ret_scopes: Vec::new(),
            port_data_names: rustc_hash::FxHashSet::default(),
            top_input_nodes: rustc_hash::FxHashSet::default(),
            trace: std::env::var_os("RUSTSYS_ELAB_TRACE").is_some(),
        };
        for u in units {
            for it in &u.items {
                match it {
                    Item::Module(m) => {
                        if e.modules.insert(m.name.name.clone(), m).is_some() {
                            e.warn("S0101", m.name.span, format!("module '{}' is defined more than once; the last definition is used", m.name.name));
                        }
                    }
                    Item::Package(p) => {
                        e.packages.insert(p.name.name.clone(), p);
                    }
                    _ => {}
                }
            }
        }
        e
    }

    pub(crate) fn err(&self, code: &'static str, span: Span, msg: impl Into<String>) -> Diagnostic {
        Diagnostic::error(code, span, msg)
    }

    pub(crate) fn warn(&mut self, code: &'static str, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::warning(code, span, msg));
    }

    /// Warns once per literal that its `z` bits are read as 0 outside wildcard operands
    /// (SYNTH-REQ-0217).
    pub(crate) fn warn_z(&mut self, span: Span) {
        if self.wildcard == 0 && self.z_warned.insert(span) {
            self.warn(
                "S0125",
                span,
                "`z` bits are read as 0; no tri-state logic is produced (SYNTH-REQ-0217)",
            );
        }
    }

    pub(crate) fn note_once(&mut self, what: &'static str, span: Span) {
        if !self.noted.contains(&what) {
            self.noted.push(what);
            self.diags.push(Diagnostic::new(
                rusteda_formats::verilog::Severity::Note,
                "S0120",
                span,
                format!("{what} ignored for synthesis"),
            ));
        }
    }

    pub(crate) fn new_scope(&mut self, parent: ScopeId, path: String) -> ScopeId {
        let nettype_none = self.scopes[parent].nettype_none;
        self.scopes.push(Scope {
            parent: Some(parent),
            path,
            nettype_none,
            ..Scope::default()
        });
        self.scopes.len() - 1
    }

    pub(crate) fn declare(
        &mut self,
        scope: ScopeId,
        name: &str,
        sym: Symbol<'a>,
        span: Span,
    ) -> EResult<()> {
        if let Some(old) = self.scopes[scope].names.get(name) {
            // Genvar declarations may be followed by their loop binding.
            if !matches!(old, Symbol::Genvar) {
                return Err(self.err(
                    "S0102",
                    span,
                    format!("'{name}' is already declared in this scope"),
                ));
            }
        }
        self.scopes[scope].names.insert(name.to_string(), sym);
        Ok(())
    }

    /// Looks up a name from a scope outwards, including package imports.
    pub(crate) fn lookup(&self, scope: ScopeId, name: &str) -> Option<Symbol<'a>> {
        let mut s = Some(scope);
        while let Some(id) = s {
            let sc = &self.scopes[id];
            if let Some(sym) = sc.names.get(name) {
                return Some(sym.clone());
            }
            for (pkg, item) in &sc.imports {
                if item.as_deref().is_none_or(|i| i == name) {
                    if let Some(ps) = self.package_scopes.get(pkg) {
                        if let Some(sym) = self.scopes[*ps].names.get(name) {
                            return Some(sym.clone());
                        }
                    }
                }
            }
            s = sc.parent;
        }
        None
    }

    /// Looks up `pkg::name`.
    pub(crate) fn lookup_path(&self, scope: ScopeId, path: &ast::Path) -> EResult<Symbol<'a>> {
        match &path.scope {
            Some(pkg) => {
                let ps = self.package_scopes.get(&pkg.name).ok_or_else(|| {
                    self.err("S0103", pkg.span, format!("unknown package '{}'", pkg.name))
                })?;
                self.scopes[*ps]
                    .names
                    .get(&path.name.name)
                    .cloned()
                    .ok_or_else(|| {
                        self.err(
                            "S0104",
                            path.name.span,
                            format!(
                                "'{}' is not declared in package '{}'",
                                path.name.name, pkg.name
                            ),
                        )
                    })
            }
            None => self.lookup(scope, &path.name.name).ok_or_else(|| {
                self.err(
                    "S0105",
                    path.name.span,
                    format!("'{}' is not declared", path.name.name),
                )
            }),
        }
    }

    /// Writes an opt-in elaboration trace line when `RUSTSYS_ELAB_TRACE` is set.
    pub(crate) fn trace(&self, message: impl std::fmt::Display) {
        if self.trace {
            eprintln!("elab: {message}");
        }
    }

    /// Finds the nearest enclosing module scope whose module has `name`.
    fn module_scope_named(&self, scope: ScopeId, name: &str) -> Option<ScopeId> {
        let mut current = Some(scope);
        while let Some(id) = current {
            if self.scopes[id].module.as_deref() == Some(name) {
                return Some(id);
            }
            current = self.scopes[id].parent;
        }
        None
    }

    /// Resolves hierarchy paths, leaving ordinary struct and array selects to the caller.
    pub(crate) fn hier_symbol(
        &mut self,
        scope: ScopeId,
        e: &Expr,
    ) -> Option<EResult<(Symbol<'a>, bool)>> {
        enum Segment<'e> {
            Name(&'e ast::Ident),
            Index(&'e Expr),
        }
        let mut segments = Vec::new();
        let mut base = e;
        let first = loop {
            match &base.kind {
                ExprKind::Member(next, name) => {
                    segments.push(Segment::Name(name));
                    base = next;
                }
                ExprKind::Index(next, index) => {
                    segments.push(Segment::Index(index));
                    base = next;
                }
                ExprKind::Ident(p) if p.scope.is_none() => break &p.name.name,
                _ => return None,
            }
        };
        if segments.is_empty() {
            return None;
        }
        let mut sym = if let Some(local) = self.lookup(scope, first) {
            local
        } else if first == &self.top_name {
            Symbol::Scope(self.top_scope)
        } else {
            Symbol::Scope(self.module_scope_named(scope, first)?)
        };
        let mut writable = true;
        for seg in segments.into_iter().rev() {
            let (current, view) = match sym {
                Symbol::Scope(s) => (s, None),
                Symbol::Interface(s, view) => (s, view),
                _ => return None,
            };
            sym = match seg {
                Segment::Name(name) => {
                    if self.scopes[current].interface_range.is_some() {
                        return Some(Err(self.err(
                            "S0136",
                            name.span,
                            "select an interface array element before accessing a member",
                        )));
                    }
                    if let Some(view) = view {
                        let port = self.scopes[current].modports[&view];
                        let direction = port.ports.iter().find(|(_, id)| id.name == name.name);
                        match direction {
                            Some((dir, _)) => writable &= *dir != ast::Direction::Input,
                            None => {
                                return Some(Err(self.err(
                                    "S0105",
                                    name.span,
                                    format!(
                                        "'{}' is not visible through modport '{view}'",
                                        name.name
                                    ),
                                )));
                            }
                        }
                    } else if self.scopes[current].modports.contains_key(&name.name) {
                        sym = Symbol::Interface(current, Some(name.name.clone()));
                        continue;
                    }
                    match self.scopes[current].names.get(&name.name) {
                        Some(value) => value.clone(),
                        None => {
                            return Some(Err(self.err(
                                "S0105",
                                name.span,
                                format!("'{}' is not declared in the selected scope", name.name),
                            )));
                        }
                    }
                }
                Segment::Index(expr) => {
                    let value = match self.eval_const_int(scope, expr) {
                        Ok(value) => value,
                        Err(e) => return Some(Err(e)),
                    };
                    match self.scopes[current].iterations.get(&value) {
                        Some(&inner) => {
                            if self.scopes[inner].is_interface
                                || self.scopes[inner].interface_range.is_some()
                            {
                                Symbol::Interface(inner, view)
                            } else {
                                Symbol::Scope(inner)
                            }
                        }
                        None => {
                            return Some(Err(self.err(
                                "S0105",
                                expr.span,
                                format!("scope has no element at index {value}"),
                            )));
                        }
                    }
                }
            };
        }
        Some(Ok((sym, writable)))
    }

    /// Hierarchical name of a declaration in a scope.
    pub(crate) fn hier_name(&self, scope: ScopeId, name: &str) -> String {
        let p = &self.scopes[scope].path;
        if p.is_empty() {
            name.to_string()
        } else {
            format!("{p}.{name}")
        }
    }

    /// Creates a signal with placeholders.
    pub(crate) fn new_signal(
        &mut self,
        name: String,
        ty: Ty,
        is_net: bool,
        span: Span,
    ) -> EResult<SigId> {
        let id = self.reserve_signal(name, ty, is_net, span)?;
        self.materialize_signal(id)?;
        Ok(id)
    }

    fn reserve_signal(&mut self, name: String, ty: Ty, is_net: bool, span: Span) -> EResult<SigId> {
        let (dims, elem) = ty.unpacked_dims();
        let elem_ty = elem.clone();
        let elem_width = elem_ty.width();
        let n_elems = ty.element_count();
        if elem_width == 0 {
            return Err(self.err("S0106", span, format!("signal '{name}' has zero width")));
        }
        let total = u64::from(elem_width) * u64::from(n_elems);
        if total > 1 << 24 {
            return Err(self.err(
                "S0107",
                span,
                format!("signal '{name}' is too large ({total} bits)"),
            ));
        }
        let id = self.signals.len() as SigId;
        self.signals.push(Signal {
            name,
            ty,
            elem_ty,
            dims,
            elem_width,
            n_elems,
            ph: Vec::new(),
            drivers: Vec::new(),
            is_net,
            span,
        });
        Ok(id)
    }

    fn materialize_signal(&mut self, id: SigId) -> EResult<()> {
        let signal = &mut self.signals[id as usize];
        let total = signal.elem_width * signal.n_elems;
        if self.aig.num_nodes().saturating_add(total as usize) > self.limits.aig_nodes {
            let span = signal.span;
            return Err(self.err("S0398", span, "elaboration AIG node budget reached"));
        }
        signal.ph.reserve_exact(total as usize);
        for b in 0..total {
            let l = self.aig.input();
            self.placeholder_of.insert(l.node(), (id, b));
            signal.ph.push(l);
        }
        signal.drivers.resize(total as usize, None);
        Ok(())
    }

    pub(crate) fn new_local(&mut self, name: &str, ty: Ty) -> LocalId {
        self.locals.push(LocalVar {
            name: name.to_string(),
            ty,
        });
        (self.locals.len() - 1) as LocalId
    }

    pub(crate) fn new_proc(&mut self, what: &'static str, span: Span) -> ProcId {
        self.procs.push(ProcInfo { what, span });
        (self.procs.len() - 1) as ProcId
    }

    /// Records a driver for one signal bit (SYNTH-REQ-0210).
    pub(crate) fn drive(
        &mut self,
        sig: SigId,
        bit: u32,
        lit: Lit,
        proc: ProcId,
        span: Span,
    ) -> EResult<()> {
        let s = &mut self.signals[sig as usize];
        match s.drivers[bit as usize] {
            Some((_, p)) if p != proc => {
                let other = self.procs[p as usize].span;
                let name = self.signals[sig as usize].name.clone();
                let loc = self.sm.describe(other);
                Err(self.err(
                    "S0201",
                    span,
                    format!(
                        "bit {bit} of '{name}' has more than one driver (other driver at {loc})"
                    ),
                ))
            }
            _ => {
                s.drivers[bit as usize] = Some((lit, proc));
                Ok(())
            }
        }
    }

    /// Current value of a variable element in the procedural environment.
    pub(crate) fn read_var(&self, key: VarKey) -> Bv {
        if let Some(env) = &self.env {
            if let Some(v) = env.vals.get(&key) {
                return v.clone();
            }
        }
        self.initial_value(key)
    }

    /// Value of a variable element before the procedure started.
    pub(crate) fn initial_value(&self, key: VarKey) -> Bv {
        match key.0 {
            VarRef::Sig(s) => {
                let sg = &self.signals[s as usize];
                let w = sg.elem_width as usize;
                sg.ph[key.1 as usize * w..(key.1 as usize + 1) * w].to_vec()
            }
            VarRef::Local(l) => {
                let (_, elem) = self.locals[l as usize].ty.unpacked_dims();
                vec![Lit::FALSE; elem.width() as usize]
            }
        }
    }

    /// Type of a variable.
    pub(crate) fn var_ty(&self, v: VarRef) -> &Ty {
        match v {
            VarRef::Sig(s) => &self.signals[s as usize].ty,
            VarRef::Local(l) => &self.locals[l as usize].ty,
        }
    }

    /// State name of a signal bit (SYNTH-REQ-0603).
    pub fn state_name(&self, sig: SigId, elem: u32, bit: u32) -> String {
        let s = &self.signals[sig as usize];
        let mut name = s.name.clone();
        // Element position to indices, outer dimension first.
        let mut rem = elem;
        let mut idx = Vec::with_capacity(s.dims.len());
        for (k, d) in s.dims.iter().enumerate() {
            let inner: u32 = s.dims[k + 1..]
                .iter()
                .map(Range::len)
                .product::<u32>()
                .max(1);
            let p = rem / inner;
            rem %= inner;
            idx.push(d.index_at_position(p));
        }
        for i in idx {
            name.push_str(&format!("[{i}]"));
        }
        if s.elem_width > 1 {
            name.push_str(&format!("[{bit}]"));
        }
        name
    }
}

/// Runs elaboration of the given top module and resolves the design.
pub fn elaborate<'a>(
    sm: &'a SourceMap,
    units: &'a [ast::SourceUnit],
    opts: &'a ElabOptions,
) -> (Option<Design>, Vec<Diagnostic>) {
    elaborate_impl(
        sm,
        units,
        opts,
        false,
        None,
        ResourceLimits::default(),
        None,
    )
}

/// Elaborates source read by the native preprocessor, retaining macro-expanded overrides.
pub fn elaborate_parsed<'a>(
    sm: &'a SourceMap,
    parsed: &'a crate::ingest::sv::Parsed,
    opts: &'a ElabOptions,
    limits: ResourceLimits,
) -> (Option<Design>, Vec<Diagnostic>) {
    elaborate_synth(sm, parsed, opts, limits, None)
}

pub(crate) fn elaborate_synth<'a>(
    sm: &'a SourceMap,
    parsed: &'a crate::ingest::sv::Parsed,
    opts: &'a ElabOptions,
    limits: ResourceLimits,
    sram_min_bits: Option<u64>,
) -> (Option<Design>, Vec<Diagnostic>) {
    elaborate_impl(
        sm,
        &parsed.units,
        opts,
        false,
        Some(&parsed.defparams),
        limits,
        parsed.sram_uses.as_ref().zip(sram_min_bits),
    )
}

/// Elaborate with bounded multiplier observations for an external proof driver.
/// Production synthesis uses `elaborate` and does not allocate these observations.
pub fn elaborate_with_multiplier_trace<'a>(
    sm: &'a SourceMap,
    units: &'a [ast::SourceUnit],
    opts: &'a ElabOptions,
) -> (Option<Design>, Vec<Diagnostic>) {
    elaborate_impl(sm, units, opts, true, None, ResourceLimits::default(), None)
}

fn elaborate_impl<'a>(
    sm: &'a SourceMap,
    units: &'a [ast::SourceUnit],
    opts: &'a ElabOptions,
    trace: bool,
    defparams: Option<&'a FxHashMap<Span, Vec<ast::ContAssign>>>,
    limits: ResourceLimits,
    sram_config: Option<(&'a crate::ingest::sv::SramUses, u64)>,
) -> (Option<Design>, Vec<Diagnostic>) {
    let mut e = Elaborator::new(sm, units);
    e.defparam_syntax = defparams;
    e.limits = limits;
    e.sram_config = sram_config;
    e.prefer_narrow_muxes = opts.prefer_narrow_muxes;
    e.aligned_selects = opts.aligned_selects;
    if trace {
        e.aig.mul_sites = Some(Vec::new());
    }
    e.aig.parallel_carry = opts.parallel_carry;
    e.aig.xor_carry = opts.xor_carry;
    e.aig.carry_cost_weight = opts.carry_cost_weight;
    e.aig.carry_plan = opts.carry_plan.clone();
    e.assume_full_case = opts.assume_full_case;
    e.assume_parallel_case = opts.assume_parallel_case;
    e.trace("entering run");
    let r = e.run(units, opts);
    match r {
        Ok(()) if !e.diags.iter().any(Diagnostic::is_error) => match e.resolve() {
            Ok(d) => {
                let diags = std::mem::take(&mut e.diags);
                (Some(d), diags)
            }
            Err(d) => {
                e.diags.push(d);
                (None, std::mem::take(&mut e.diags))
            }
        },
        Ok(()) => (None, std::mem::take(&mut e.diags)),
        Err(d) => {
            e.diags.push(d);
            (None, std::mem::take(&mut e.diags))
        }
    }
}
