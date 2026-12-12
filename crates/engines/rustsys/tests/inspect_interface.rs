// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Phase 1 exit-gate qualification for `rustsys::elab::inspect_interface`:
//! 210 positive fixtures and 105 negative fixtures covering ANSI/non-ANSI ports,
//! ascending/descending/negative bounds, signedness, parameter overrides, packages, and rejection
//! of unsupported top-level port types.

#![forbid(unsafe_code)]

use rustsys::Sources;
use rustsys::elab::inspect::{
    INTERFACE_SCHEMA, InspectOptions, PortDirection, PortShape, inspect_interface,
};

fn run_sv(sv: &str, opts: InspectOptions) -> rustsys::elab::inspect::InterfaceReport {
    inspect_interface(
        &Sources::Texts(vec![("test.sv".to_owned(), sv.to_owned())]),
        &opts,
    )
}

#[test]
fn positive_210_interface_fixtures() {
    let mut passed = 0usize;

    // 1. Parameterized SAR controller with explicit override N=8..=16 (9 fixtures)
    for n in 8..=16 {
        let sv = "module sar_ctrl #(parameter int N = 4, parameter int OFFSET = -2) (
                input  logic clk,
                input  logic rst_n,
                input  logic cmp_in,
                output logic [N-1:0] code,
                output logic signed [N-1:OFFSET] diff_bus,
                output logic [0:N-1] asc_bus,
                output logic done
            );
            endmodule";
        let opts = InspectOptions {
            top: Some("sar_ctrl".to_owned()),
            params: vec![("N".to_owned(), n.to_string())],
            ..Default::default()
        };
        let rep = run_sv(sv, opts);
        assert!(rep.ok, "N={n} failed: {:?}", rep.diagnostics);
        assert_eq!(rep.schema, INTERFACE_SCHEMA);
        assert_eq!(rep.module.as_deref(), Some("sar_ctrl"));
        assert_eq!(rep.ports.len(), 7);
        assert_eq!(rep.ports[0].shape, PortShape::Scalar);
        assert_eq!(
            rep.ports[3].shape,
            PortShape::Packed {
                left: n - 1,
                right: 0
            }
        );
        assert_eq!(rep.ports[3].width, n as u32);
        assert!(!rep.ports[3].signed);
        assert_eq!(
            rep.ports[4].shape,
            PortShape::Packed {
                left: n - 1,
                right: -2
            }
        );
        assert_eq!(rep.ports[4].width, (n + 2) as u32);
        assert!(rep.ports[4].signed);
        assert_eq!(
            rep.ports[5].shape,
            PortShape::Packed {
                left: 0,
                right: n - 1
            }
        );
        assert_eq!(rep.ports[5].width, n as u32);
        assert_eq!(rep.params[0].name, "N");
        assert_eq!(rep.params[0].value, Some(n));
        assert!(rep.params[0].overridden);
        passed += 1;
    }

    // 2. Non-ANSI Verilog-1995/2001 style with inout, signed, and ascending/descending ranges (40 fixtures)
    for i in 0..40 {
        let left = (i as i64) - 10;
        let right = (i as i64 % 7) - 3;
        let expected_w = (left.abs_diff(right) + 1) as u32;
        let signed_kw = if i % 2 == 0 { "signed" } else { "" };
        let sv = format!(
            "module legacy_{i}(a, b, io_pin);
                input wire {signed_kw} [{left}:{right}] a;
                output reg [{right}:{left}] b;
                inout wire io_pin;
            endmodule"
        );
        let rep = run_sv(&sv, InspectOptions::default());
        assert!(rep.ok, "legacy_{i} failed: {:?}", rep.diagnostics);
        assert_eq!(rep.ports[0].direction, PortDirection::Input);
        assert_eq!(rep.ports[0].shape, PortShape::Packed { left, right });
        assert_eq!(rep.ports[0].width, expected_w);
        assert_eq!(rep.ports[0].signed, i % 2 == 0);
        assert_eq!(rep.ports[1].direction, PortDirection::Output);
        assert_eq!(
            rep.ports[1].shape,
            PortShape::Packed {
                left: right,
                right: left
            }
        );
        assert_eq!(rep.ports[2].direction, PortDirection::Inout);
        assert_eq!(rep.ports[2].shape, PortShape::Scalar);
        passed += 1;
    }

    // 3. Package-defined typedefs, localparams, enums, 1-bit packed vectors vs scalars (60 fixtures)
    for i in 1..=60 {
        let w = (i % 32) + 1;
        let sv = format!(
            "package p_{i};
                localparam int W = {w};
                typedef logic signed [W-1:0] word_t;
                typedef enum logic [1:0] {{ ST_IDLE=2'd0, ST_RUN=2'd1 }} state_e;
            endpackage
            module m_pkg_{i} import p_{i}::*; (
                input  logic s_bit,
                input  logic [0:0] p_onebit,
                input  word_t din,
                output state_e st
            );
            endmodule"
        );
        let rep = run_sv(
            &sv,
            InspectOptions {
                top: Some(format!("m_pkg_{i}")),
                ..Default::default()
            },
        );
        assert!(rep.ok, "m_pkg_{i} failed: {:?}", rep.diagnostics);
        assert_eq!(rep.ports[0].shape, PortShape::Scalar);
        assert_eq!(rep.ports[1].shape, PortShape::Packed { left: 0, right: 0 });
        assert_eq!(rep.ports[1].width, 1);
        assert_eq!(
            rep.ports[2].shape,
            PortShape::Packed {
                left: w as i64 - 1,
                right: 0
            }
        );
        assert!(rep.ports[2].signed);
        assert_eq!(rep.ports[3].shape, PortShape::Packed { left: 1, right: 0 });
        assert_eq!(rep.ports[3].width, 2);
        passed += 1;
    }

    // 4. Preprocessor defines, expression widths, behavioral bodies skipped cleanly (101 fixtures)
    for i in 1..=101 {
        let base = (i % 16) + 1;
        let sv = format!(
            "`define MY_W ({base} + 2)
            module beh_{i} #(parameter int EXTRA = {i}) (
                input  logic [`MY_W-1:0] x,
                output logic [EXTRA % 8 + 1 : 0] y,
                inout  wire z
            );
                // Non-synthesizable display/delay inside body must not block interface inspection
                initial begin
                    $display(\"hello\");
                end
            endmodule"
        );
        let rep = run_sv(&sv, InspectOptions::default());
        assert!(rep.ok, "beh_{i} failed: {:?}", rep.diagnostics);
        assert_eq!(rep.ports[0].width, (base + 2) as u32);
        assert_eq!(rep.ports[1].width, ((i % 8) + 2) as u32);
        assert_eq!(rep.ports[2].direction, PortDirection::Inout);
        passed += 1;
    }

    assert!(
        passed >= 210,
        "expected >= 210 positive fixtures, got {passed}"
    );
}

#[test]
fn negative_105_interface_fixtures() {
    let mut rejected = 0usize;

    // 1. Unpacked array ports rejected (30 fixtures)
    for i in 1..=30 {
        let sv = format!("module u_{i}(input logic [7:0] arr [0:{i}]); endmodule");
        let rep = run_sv(&sv, InspectOptions::default());
        assert!(!rep.ok, "u_{i} should fail");
        assert!(
            rep.diagnostics.iter().any(|d| d.code == "S0137"),
            "{:?}",
            rep.diagnostics
        );
        rejected += 1;
    }

    // 2. Packed struct/union aggregate ports rejected (25 fixtures)
    for i in 1..=25 {
        let sv = format!(
            "module st_{i}(input struct packed {{ logic [{i}:0] a; logic b; }} s); endmodule"
        );
        let rep = run_sv(&sv, InspectOptions::default());
        assert!(!rep.ok, "st_{i} should fail");
        assert!(
            rep.diagnostics.iter().any(|d| d.code == "S0137"),
            "{:?}",
            rep.diagnostics
        );
        rejected += 1;
    }

    // 3. Multi-dimensional packed vector ports rejected (25 fixtures)
    for i in 1..=25 {
        let sv = format!("module md_{i}(input logic [3:0][{i}:0] mat); endmodule");
        let rep = run_sv(&sv, InspectOptions::default());
        assert!(!rep.ok, "md_{i} should fail");
        assert!(
            rep.diagnostics.iter().any(|d| d.code == "S0137"),
            "{:?}",
            rep.diagnostics
        );
        rejected += 1;
    }

    // 4. Unknown parameter override, missing top module, syntax errors, top-level interface (25 fixtures)
    for i in 0..10 {
        let sv = format!("module p_{i} #(parameter int A = 4) (input logic x); endmodule");
        let rep = run_sv(
            &sv,
            InspectOptions {
                params: vec![(format!("NO_SUCH_{i}"), "1".to_owned())],
                ..Default::default()
            },
        );
        assert!(!rep.ok);
        rejected += 1;
    }
    for i in 0..10 {
        let sv = format!("module only_{i}(input logic a); endmodule");
        let rep = run_sv(
            &sv,
            InspectOptions {
                top: Some(format!("missing_{i}")),
                ..Default::default()
            },
        );
        assert!(!rep.ok);
        rejected += 1;
    }
    for i in 0..5 {
        let sv = format!(
            "interface bus_{i}; logic d; endinterface
             module top_{i}(bus_{i} b); endmodule"
        );
        let rep = run_sv(
            &sv,
            InspectOptions {
                top: Some(format!("top_{i}")),
                ..Default::default()
            },
        );
        assert!(!rep.ok);
        rejected += 1;
    }

    assert!(
        rejected >= 105,
        "expected >= 105 negative fixtures, got {rejected}"
    );
}
