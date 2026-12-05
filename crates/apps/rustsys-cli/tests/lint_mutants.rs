// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

#![deny(unsafe_code)]

#[path = "common/phase8.rs"]
mod phase8;

use std::time::{Duration, Instant};

use phase8::{Scratch, external, json, ok, string};

const MUTANTS: &[(&str, &str, &str)] = &[
    (
        "L001",
        "delay_block",
        "module delay_block(input a, output logic y); always @* #1 y=a; endmodule",
    ),
    (
        "L001",
        "delay_assignment",
        "module delay_assignment(input a, output logic y); always @* y = #2 a; endmodule",
    ),
    (
        "L001",
        "initial_state",
        "module initial_state(output logic y); initial y=1'b0; endmodule",
    ),
    (
        "L002",
        "latch_if",
        "module latch_if(input a,s, output logic y); always_comb if(s) y=a; endmodule",
    ),
    (
        "L002",
        "latch_case",
        "module latch_case(input a, input [1:0] s, output logic y); always @* case(s) 2'b01: y=a; default: ; endcase endmodule",
    ),
    (
        "L002",
        "latch_slice",
        "module latch_slice(input [1:0] a,input s,output logic [1:0] y); always_comb begin y[0]=a[0]; if(s)y[1]=a[1]; end endmodule",
    ),
    (
        "L003",
        "sense_rhs",
        "module sense_rhs(input a,b,output logic y); always @(a) y=a&b; endmodule",
    ),
    (
        "L003",
        "sense_condition",
        "module sense_condition(input a,b,sel,output logic y); always @(a or b) if(sel)y=a; else y=b; endmodule",
    ),
    (
        "L003",
        "sense_index",
        "module sense_index(input [3:0] a,input [1:0] ix,output logic y); always @(a) y=a[ix]; endmodule",
    ),
    (
        "L004",
        "blocking_ff",
        "module blocking_ff(input clk,a,output logic y); always_ff @(posedge clk) y=a; endmodule",
    ),
    (
        "L004",
        "blocking_edge",
        "module blocking_edge(input clk,a,output reg y); always @(negedge clk) y=a; endmodule",
    ),
    (
        "L004",
        "blocking_reset",
        "module blocking_reset(input clk,rst,a,output logic y); always_ff @(posedge clk or posedge rst) if(rst)y=1'b0; else y<=a; endmodule",
    ),
    (
        "L005",
        "nonblocking_always",
        "module nonblocking_always(input a,output reg y); always @* y<=a; endmodule",
    ),
    (
        "L005",
        "nonblocking_comb",
        "module nonblocking_comb(input a,output logic y); always_comb y<=a; endmodule",
    ),
    (
        "L005",
        "nonblocking_slice",
        "module nonblocking_slice(input [1:0] a,output logic [1:0] y); always_comb begin y[1]=a[1]; y[0]<=a[0]; end endmodule",
    ),
    (
        "L006",
        "width_assignment",
        "module width_assignment(input [7:0] a,output [3:0] y); assign y=a; endmodule",
    ),
    (
        "L006",
        "width_operand",
        "module width_operand(input [3:0] a,input [1:0] b,output [3:0] y); assign y=a^b; endmodule",
    ),
    (
        "L006",
        "width_port",
        "module port4(input [3:0] a,output [3:0] y); assign y=a; endmodule module width_port(input [7:0] d,output [3:0] q); port4 u(.a(d),.y(q)); endmodule",
    ),
    (
        "L007",
        "multi_assign",
        "module multi_assign(input a,b,output y); assign y=a; assign y=b; endmodule",
    ),
    (
        "L007",
        "multi_ff",
        "module multi_ff(input clk,a,b,output logic y); always_ff @(posedge clk)y<=a; always_ff @(negedge clk)y<=b; endmodule",
    ),
    (
        "L007",
        "multi_slice",
        "module multi_slice(input [1:0] a,b,output [2:0] y); assign y[1:0]=a; assign y[2:1]=b; endmodule",
    ),
    (
        "L008",
        "undriven_output",
        "module undriven_output(output y); endmodule",
    ),
    (
        "L008",
        "undriven_signal",
        "module undriven_signal(input a, output y); wire b; assign y=b&a; endmodule",
    ),
    (
        "L008",
        "undriven_bit",
        "module undriven_bit(input a, output [1:0] y); assign y[0]=a; endmodule",
    ),
    (
        "L009",
        "loop_self",
        "module loop_self(input a,output y); assign y=y^a; endmodule",
    ),
    (
        "L009",
        "loop_pair",
        "module loop_pair(input a,output y); wire t; assign t=y^a; assign y=~t; endmodule",
    ),
    (
        "L009",
        "loop_three",
        "module loop_three(input a,output logic y); wire t,u; assign t=y^a; assign u=~t; always_comb y=u; endmodule",
    ),
    (
        "L010",
        "unused_input",
        "module unused_input(input a,b,output y); assign y=a; endmodule",
    ),
    (
        "L010",
        "unused_wire",
        "module unused_wire(input a,output y); wire scratch; assign scratch=~a; assign y=a; endmodule",
    ),
    (
        "L010",
        "unused_register",
        "module unused_register(input clk,a,output y); logic hidden; always_ff @(posedge clk)hidden<=a; assign y=a; endmodule",
    ),
    (
        "L011",
        "case_incomplete",
        "module case_incomplete(input [1:0] s, output logic y); always_comb begin y=0; case(s) 2'b00:y=1; 2'b01:y=0; endcase end endmodule",
    ),
    (
        "L011",
        "case_duplicate",
        "module case_duplicate(input s,a,b,output logic y); always_comb case(s) 1'b0:y=a; 1'b0:y=b; default:y=0; endcase endmodule",
    ),
    (
        "L011",
        "case_wildcard",
        "module case_wildcard(input [1:0] s,input a,b,output logic y); always_comb casez(s) 2'b0?:y=a; 2'b?1:y=b; default:y=0; endcase endmodule",
    ),
];

const CLEAN: &[(&str, &str)] = &[
    (
        "clean_sensitivity",
        "module clean_sensitivity(input a,b,output logic y); always @(a or b) y=a|b; endmodule",
    ),
    (
        "clean_split",
        "module clean_split(input a,b,output [1:0] y); assign y[0]=a; assign y[1]=b; endmodule",
    ),
    (
        "clean_complete",
        "module clean_complete(input s,a,b,output logic y); always_comb case(s) 1'b0:y=a; 1'b1:y=b; endcase endmodule",
    ),
    (
        "clean_seq",
        "module clean_seq(input clk,rst,a,output logic y); always_ff @(posedge clk or posedge rst) if(rst)y<=1'b0; else y<=a; endmodule",
    ),
    (
        "clean_rom",
        "module clean_rom(input a,output [3:0] y); logic [3:0] rom[0:1]; initial begin rom[0]=4'd3; rom[1]=4'd7; end assign y=rom[a]; endmodule",
    ),
    (
        "clean_cast",
        "module clean_cast(input [7:0] a,output [3:0] y); assign y=4'(a); endmodule",
    ),
    (
        "clean_block",
        "module clean_block(input a,b,output logic y); always_comb begin logic t; t=a^b; y=t; end endmodule",
    ),
];

#[test]
fn catches_every_mutant_with_no_clean_findings() {
    let scratch = Scratch::new("lint");
    let mutants: Vec<_> = MUTANTS
        .iter()
        .map(|(_, name, text)| scratch.write(&format!("{name}.sv"), text))
        .collect();
    let clean: Vec<_> = CLEAN
        .iter()
        .map(|(name, text)| scratch.write(&format!("{name}.sv"), text))
        .collect();
    let start = Instant::now();
    let result = scratch
        .cli()
        .args(["lint", "--json"])
        .args(&mutants)
        .args(&clean)
        .output()
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(result.status.code(), Some(1));
    let report = json(&result);
    assert_eq!(report["schema"], "rusteda.v1");
    let diagnostics = report["diagnostics"].as_array().unwrap();
    let mut caught = 0;
    for ((code, name, _), source) in MUTANTS.iter().zip(&mutants) {
        let found = diagnostics
            .iter()
            .find(|d| d["code"] == *code && d["file"] == source.display().to_string());
        let d = found.unwrap_or_else(|| panic!("{name} missed {code}\n{report:#}"));
        assert!(d["column"].as_u64().unwrap() >= 1 && d["line"].as_u64().unwrap() >= 1);
        caught += 1;
    }
    for path in &clean {
        assert!(
            !diagnostics
                .iter()
                .any(|d| d["file"] == path.display().to_string()),
            "{}\n{report:#}",
            path.display()
        );
    }
    assert_eq!(caught, 33);
    assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");
    eprintln!(
        "lint: {caught}/{} mutants, {} clean, {:.2} ms elapsed",
        MUTANTS.len(),
        CLEAN.len(),
        elapsed.as_secs_f64() * 1000.0
    );

    let warnings = &mutants[3];
    assert_eq!(
        scratch
            .cli()
            .arg("lint")
            .arg(warnings)
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        scratch
            .cli()
            .args(["lint", "--strict"])
            .arg(warnings)
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        scratch
            .cli()
            .args(["lint", "--deny", "UNINTENDED_LATCH"])
            .arg(warnings)
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    ok(scratch
        .cli()
        .args(["lint", "--strict", "--allow", "L002"])
        .arg(warnings));
}

#[test]
fn representative_findings_agree_with_verilator() {
    let Some(verilator) = external("verilator") else {
        return;
    };
    let scratch = Scratch::new("lint-verilator");
    let pairs = [
        ("latch_if", "LATCH"),
        ("blocking_ff", "BLKSEQ"),
        ("nonblocking_comb", "COMBDLY"),
        ("width_assignment", "WIDTHTRUNC"),
        ("undriven_signal", "UNDRIVEN"),
        ("unused_input", "UNUSEDSIGNAL"),
        ("case_incomplete", "CASEINCOMPLETE"),
        ("case_wildcard", "CASEOVERLAP"),
    ];
    for (name, class) in pairs {
        let (rule, _, rtl) = MUTANTS
            .iter()
            .find(|(_, mutant, _)| *mutant == name)
            .unwrap();
        let source = scratch.write(&format!("{name}.sv"), rtl);
        let oracle = scratch
            .command(&verilator)
            .args(["--lint-only", "-Wall", "--timing"])
            .arg(&source)
            .output()
            .unwrap();
        let stderr = string(&oracle.stderr);
        assert!(
            stderr.contains(&format!("%Warning-{class}")),
            "{name}: {stderr}"
        );
        let report = json(
            &scratch
                .cli()
                .args(["lint", "--json"])
                .arg(source)
                .output()
                .unwrap(),
        );
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == *rule && d["severity"] == "warning")
        );
    }
    eprintln!(
        "lint: {} matching live Verilator warning classes",
        pairs.len()
    );
}
