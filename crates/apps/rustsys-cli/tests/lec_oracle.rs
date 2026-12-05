// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

#![deny(unsafe_code)]

#[path = "common/phase8.rs"]
mod phase8;

use std::fmt::Write;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

use phase8::{Scratch, external, json, ok, pdk, quoted, string};

const RAM: &str = "module RAM(input wire CLK,WE,input wire [2:0] ADDR,input wire [3:0] D,output wire [3:0] Q); endmodule\n";
const RAM_LIB: &str = r#"
library (test_sram) {
    type(ADDR_T) { base_type: array; data_type: bit; bit_width: 3; bit_from: 2; bit_to: 0; downto: true; }
    type(DATA_T) { base_type: array; data_type: bit; bit_width: 4; bit_from: 3; bit_to: 0; downto: true; }
    cell(RAM) { is_macro_cell: true; area: 40;
        pin(CLK) { direction: input; clock: true; } pin(WE) { direction: input; }
        bus(ADDR) { bus_type: ADDR_T; direction: input; }
        bus(D) { bus_type: DATA_T; direction: input; }
        bus(Q) { bus_type: DATA_T; direction: output; }
    }
}
"#;

const CELLS: &str = r#"
library (mutation_cells) {
    cell(AND2) { area: 1; pin(A) { direction: input; } pin(B) { direction: input; }
        pin(Y) { direction: output; function: "A&B"; } }
    cell(NAND2) { area: 1; pin(A) { direction: input; } pin(B) { direction: input; }
        pin(Y) { direction: output; function: "!(A&B)"; } }
    cell(XOR2) { area: 1; pin(A) { direction: input; } pin(B) { direction: input; }
        pin(Y) { direction: output; function: "A^B"; } }
    cell(XNOR2) { area: 1; pin(A) { direction: input; } pin(B) { direction: input; }
        pin(Y) { direction: output; function: "!(A^B)"; } }
    cell(INV) { area: 1; pin(A) { direction: input; }
        pin(Y) { direction: output; function: "!A"; } }
    cell(BUF) { area: 1; pin(A) { direction: input; }
        pin(Y) { direction: output; function: "A"; } }
    cell(MUX) { area: 2; pin(A) { direction: input; } pin(B) { direction: input; } pin(S) { direction: input; }
        pin(Y) { direction: output; function: "(A&!S)|(B&S)"; } }
    cell(FA) { area: 3; pin(A) { direction: input; } pin(B) { direction: input; } pin(CI) { direction: input; }
        pin(S) { direction: output; function: "A^B^CI"; }
        pin(CO) { direction: output; function: "(A&B)|(A&CI)|(B&CI)"; } }
    cell(TIELO) { area: 1; cell_footprint: "tielo";
        pin(Y) { direction: output; driver_type: open_source; function: "0"; } }
    cell(TIEHI) { area: 1; cell_footprint: "tiehi";
        pin(Y) { direction: output; driver_type: open_drain; function: "1"; } }
    cell(DFF) { area: 3; ff(IQ,IQN) { clocked_on: "CLK"; next_state: "D"; }
        pin(CLK) { direction: input; } pin(D) { direction: input; }
        pin(Q) { direction: output; function: "IQ"; } }
    cell(DCLR) { area: 3; ff(IQ,IQN) { clocked_on: "CLK"; next_state: "D"; clear: "!RN"; }
        pin(CLK) { direction: input; } pin(RN) { direction: input; } pin(D) { direction: input; }
        pin(Q) { direction: output; function: "IQ"; } pin(QN) { direction: output; function: "IQN"; } }
    cell(DSET) { area: 3; ff(IQ,IQN) { clocked_on: "CLK"; next_state: "D"; preset: "!RN"; }
        pin(CLK) { direction: input; } pin(RN) { direction: input; } pin(D) { direction: input; }
        pin(Q) { direction: output; function: "IQ"; } pin(QN) { direction: output; function: "IQN"; } }
    cell(DHIGH) { area: 3; ff(IQ,IQN) { clocked_on: "CLK"; next_state: "D"; clear: "RN"; }
        pin(CLK) { direction: input; } pin(RN) { direction: input; } pin(D) { direction: input; }
        pin(Q) { direction: output; function: "IQ"; } }
    cell(DFALL) { area: 3; ff(IQ,IQN) { clocked_on: "!CLK"; next_state: "D"; clear: "!RN"; }
        pin(CLK) { direction: input; } pin(RN) { direction: input; } pin(D) { direction: input; }
        pin(Q) { direction: output; function: "IQ"; } }
}
"#;

const TOP: &str = "module top(input wire clk,rst_n,sel,en,input wire [2:0] addr,input wire [3:0] a,b,output wire [3:0] sum,mul,selected,mem,output logic [3:0] state);";
const RTL: &str = r#"
wire [3:0] ram_q;
assign sum = a + b;
assign mul = a * b;
assign selected = sel ? a : b;
assign mem = ram_q ^ sum;
always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) state <= 4'b0010;
    else if (en) state <= {state[2:0],a[0]^state[3]};
end
RAM ram(.CLK(clk),.WE(en),.ADDR(addr),.D(selected),.Q(ram_q));
endmodule
"#;

fn transition_netlist() -> String {
    let mut netlist = TOP.replace("output logic", "output wire");
    netlist.push_str("\nwire lo,hi,fb;\nwire [4:0] c;\nwire [3:0] ram_q,nd,s,p;\nTIELO tlo(.Y(lo));\nTIEHI thi(.Y(hi));\nassign c[0] = lo;\nXOR2 feedback(.A(a[0]),.B(state[3]),.Y(fb));\n");
    for i in 0..4 {
        let so = i + 1;
        let d = if i == 0 {
            "fb".into()
        } else {
            format!("state[{}]", i - 1)
        };
        let ff = if i == 1 { "DSET" } else { "DCLR" };
        writeln!(
            netlist,
            "FA add{i}(.A(a[{i}]),.B(b[{i}]),.CI(c[{i}]),.S(s[{i}]),.CO(c[{so}]));"
        )
        .unwrap();
        writeln!(
            netlist,
            "MUX select{i}(.A(b[{i}]),.B(a[{i}]),.S(sel),.Y(selected[{i}]));"
        )
        .unwrap();
        writeln!(
            netlist,
            "MUX enable{i}(.A(state[{i}]),.B({d}),.S(en),.Y(nd[{i}]));"
        )
        .unwrap();
        writeln!(
            netlist,
            "{ff} f{i}(.CLK(clk),.RN(rst_n),.D(nd[{i}]),.Q(state[{i}]));"
        )
        .unwrap();
        writeln!(
            netlist,
            "XOR2 memory{i}(.A(ram_q[{i}]),.B(s[{i}]),.Y(mem[{i}]));"
        )
        .unwrap();
        writeln!(netlist, "assign sum[{i}] = s[{i}];").unwrap();
        writeln!(netlist, "assign mul[{i}] = p[{i}];").unwrap();
    }
    for row in 0..4 {
        for col in row..4 {
            writeln!(netlist, "wire pp{row}_{col}; AND2 prod{row}_{col}(.A(a[{}]),.B(b[{row}]),.Y(pp{row}_{col}));", col - row).unwrap();
        }
        if row == 0 {
            continue;
        }
        writeln!(
            netlist,
            "wire [3:0] acc{row}; wire [4:0] cy{row}; assign cy{row}[{row}] = lo;"
        )
        .unwrap();
        for col in row..4 {
            let prev = if row == 1 {
                format!("pp0_{col}")
            } else {
                format!("acc{}[{col}]", row - 1)
            };
            writeln!(netlist, "FA acc_{row}_{col}(.A({prev}),.B(pp{row}_{col}),.CI(cy{row}[{col}]),.S(acc{row}[{col}]),.CO(cy{row}[{}]));", col + 1).unwrap();
        }
    }
    netlist.push_str("assign p[0] = pp0_0;\nassign p[1] = acc1[1];\nassign p[2] = acc2[2];\nassign p[3] = acc3[3];\nRAM ram(.CLK(clk),.WE(en),.ADDR(addr),.D(selected),.Q(ram_q));\nendmodule\n");
    netlist
}

fn lec(d: &Scratch, gold: &Path, gate: &Path, libs: &[&Path], extra: &[&str]) -> Output {
    let mut cli = d.cli();
    cli.args(["lec", "--json", "--top", "top", "--gold"])
        .arg(gold)
        .arg("--gate")
        .arg(gate)
        .args(extra);
    for lib in libs {
        cli.arg("--lib").arg(lib);
    }
    cli.output().unwrap()
}

fn equivalent(output: &Output) -> serde_json::Value {
    let report = json(output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{report:#}\n{}",
        string(&output.stderr)
    );
    assert_eq!(report["status"], "equivalent", "{report:#}");
    assert_eq!(report["ok"], true);
    report
}

#[test]
fn catches_44_logic_state_and_macro_mutants() {
    let d = Scratch::new("lec-mutants");
    let gold = d.write("gold.sv", format!("{RAM}{TOP}\n{RTL}"));
    let lib = d.write("cells.lib", CELLS);
    let gate = transition_netlist();
    let gate_path = d.write("gate.v", &gate);
    let base = equivalent(&lec(&d, &gold, &gate_path, &[&lib], &["--blackbox", "RAM"]));
    let structural_ref = d.write("gold.v", format!("{RAM}{gate}"));
    let structural = equivalent(&lec(
        &d,
        &structural_ref,
        &gate_path,
        &[&lib],
        &["--blackbox", "RAM"],
    ));
    assert_eq!(structural["proof_outputs"], base["proof_outputs"]);
    assert_eq!(base["matched_state_bits"], 4);
    assert_eq!(base["proof_outputs"], 29);
    let mut variants = Vec::new();
    for name in ["sum", "mul"] {
        let src = if name == "sum" { "s" } else { "p" };
        for bit in 0..4 {
            for (value, tie) in [(0, "lo"), (1, "hi")] {
                variants.push((
                    format!("{name}-{bit}-stuck-{value}"),
                    format!("assign {name}[{bit}] = {src}[{bit}];"),
                    format!("assign {name}[{bit}] = {tie};"),
                ));
            }
        }
    }
    for bit in 0..4 {
        variants.push((
            format!("xor-polarity-{bit}"),
            format!("XOR2 memory{bit}("),
            format!("XNOR2 memory{bit}("),
        ));
    }
    for bit in 1..4 {
        variants.push((
            format!("carry-{bit}"),
            format!(".CI(c[{bit}])"),
            ".CI(lo)".into(),
        ));
    }
    for (row, col) in [(0, 0), (0, 1), (1, 2), (2, 3)] {
        variants.push((
            format!("product-{row}-{col}"),
            format!("AND2 prod{row}_{col}("),
            format!("NAND2 prod{row}_{col}("),
        ));
    }
    for (label, original, changed) in [
        (
            "wrong-select",
            "MUX select0(.A(b[0]),.B(a[0]),.S(sel)",
            "MUX select0(.A(b[0]),.B(a[0]),.S(en)",
        ),
        (
            "swap-mux-data",
            "MUX select1(.A(b[1]),.B(a[1]),.S(sel)",
            "MUX select1(.A(a[1]),.B(b[1]),.S(sel)",
        ),
        ("wrong-reset-polarity", "DCLR f0(", "DHIGH f0("),
        ("wrong-clock-edge", "DCLR f2(", "DFALL f2("),
        (
            "missing-async-reset",
            "DCLR f3(.CLK(clk),.RN(rst_n),",
            "DFF f3(.CLK(clk),",
        ),
        ("wrong-reset-value", "DSET f1(", "DCLR f1("),
        (
            "q-to-qn",
            ".D(nd[0]),.Q(state[0])",
            ".D(nd[0]),.QN(state[0])",
        ),
        (
            "drop-enable",
            "MUX enable1(.A(state[1]),.B(state[0]),.S(en)",
            "MUX enable1(.A(state[1]),.B(state[0]),.S(hi)",
        ),
        (
            "wrong-fsm-step",
            "MUX enable2(.A(state[2]),.B(state[1]),.S(en)",
            "MUX enable2(.A(state[2]),.B(state[0]),.S(en)",
        ),
        ("feedback-polarity", "XOR2 feedback(", "XNOR2 feedback("),
        ("wrong-fsm-clock", "DCLR f3(.CLK(clk)", "DCLR f3(.CLK(en)"),
        (
            "macro-address-swap",
            ".ADDR(addr)",
            ".ADDR({addr[1],addr[2],addr[0]})",
        ),
        (
            "macro-data-swap",
            ".D(selected)",
            ".D({selected[2],selected[3],selected[1:0]})",
        ),
        (
            "macro-read-swap",
            ".Q(ram_q)",
            ".Q({ram_q[2],ram_q[3],ram_q[1:0]})",
        ),
        (
            "macro-write-enable",
            "RAM ram(.CLK(clk),.WE(en)",
            "RAM ram(.CLK(clk),.WE(sel)",
        ),
        ("macro-clock", "RAM ram(.CLK(clk)", "RAM ram(.CLK(rst_n)"),
        ("wrong-tie-value", "TIELO tlo(", "TIEHI tlo("),
    ] {
        variants.push((label.into(), original.into(), changed.into()));
    }
    assert_eq!(variants.len(), 44);
    let mut unique = std::collections::BTreeSet::new();
    for (name, old, new) in variants {
        assert_eq!(gate.matches(&old).count(), 1, "{name}: {old}");
        let text = gate.replacen(&old, &new, 1);
        assert!(unique.insert(text.clone()), "duplicate mutant: {name}");
        let faulty = d.write("mutant.v", text);
        let output = lec(&d, &gold, &faulty, &[&lib], &["--blackbox", "RAM"]);
        let report = json(&output);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{name}: {report:#}\n{}",
            string(&output.stderr)
        );
        assert_eq!(report["status"], "not_equivalent", "{name}: {report:#}");
        assert!(
            !report["cex"]["bit"].as_str().unwrap().is_empty(),
            "{name}: {report:#}"
        );
        assert!(
            !report["cex"]["inputs"].as_array().unwrap().is_empty(),
            "{name}: {report:#}"
        );
    }
    eprintln!(
        "LEC: {}/44 mutants with concrete counterexamples",
        unique.len()
    );
}

#[test]
fn bounded_results_are_deterministic_with_one_and_four_threads() {
    let d = Scratch::new("lec-determinism");
    let gold = d.write("gold.sv", format!("{RAM}{TOP}\n{RTL}"));
    let lib = d.write("cells.lib", CELLS);
    let gate = d.write("gate.v", transition_netlist());
    let run = |threads| {
        let output = lec(
            &d,
            &gold,
            &gate,
            &[&lib],
            &["--blackbox", "RAM", "--threads", threads],
        );
        let report = equivalent(&output);
        assert_eq!(report["schema"], "rusteda.v1");
        // Compare the original JSON bytes, apart from wall_ms.
        string(&output.stdout)
            .lines()
            .filter(|l| !l.contains("\"wall_ms\""))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(run("1"), run("4"));
    for limit in [
        ["--max-conflicts", "0"],
        ["--max-conflicts", "1"],
        ["--timeout-secs", "0"],
    ] {
        let output = lec(
            &d,
            &gold,
            &gate,
            &[&lib],
            &["--blackbox", "RAM", limit[0], limit[1]],
        );
        assert_eq!(output.status.code(), Some(2));
        let report = json(&output);
        assert_eq!(report["status"], "unverified", "{report:#}");
        assert_eq!(report["code"], "LEC003");
        assert_eq!(report["ok"], false);
    }
}

const ALU: &str = r#"
module top(input clk,rst_n,input [7:0] a,b,input [1:0] op, output [7:0] y);
    logic [7:0] q;
    wire [7:0] f = op==2'd0 ? a+b : op==2'd1 ? a-b : op==2'd2 ? a^b : a&b;
    always @(posedge clk or negedge rst_n) if (!rst_n) q <= 8'h25; else q <= f;
    assign y=q ^ a;
endmodule
"#;

// A complete SubBytes and MixColumns transformation on one AES column, with a round key.
const AES_COLUMN: &str = r#"
module top(input clk,rst_n,input [31:0] a,k,output [31:0] y);
    function automatic [7:0] sbox(input [7:0] a);
        localparam [2047:0] TABLE = 2048'h16bb54b00f2d99416842e6bf0d89a18cdf2855cee9871e9b948ed9691198f8e19e1dc186b95735610ef6034866b53e708a8bbd4b1f74dde8c6b4a61c2e2578ba08ae7a65eaf4566ca94ed58d6d37c8e779e4959162acd3c25c2406490a3a32e0db0b5ede14b8ee4688902a22dc4f816073195d643d7ea7c41744975fec130ccdd2f3ff1021dab6bcf5389d928f40a351a89f3c507f02f94585334d43fbaaefd0cf584c4a39becb6a5bb1fc20ed00d153842fe329b3d63b52a05a6e1b1a2c830975b227ebe28012079a059618c323c7041531d871f1e5a534ccf73f362693fdb7c072a49cafa2d4adf04759fa7dc982ca76abd7fe2b670130c56f6bf27b777c63;
        sbox = TABLE[{a,3'b000}+:8];
    endfunction
    function automatic [7:0] xt(input [7:0] a);
        xt = {a[6:0],1'b0} ^ (a[7] ? 8'h1b : 8'h00);
    endfunction
    wire [7:0] x0=sbox(a[7:0]); wire [7:0] x1=sbox(a[15:8]);
    wire [7:0] x2=sbox(a[23:16]); wire [7:0] x3=sbox(a[31:24]);
    wire [7:0] t=x0^x1^x2^x3;
    reg [31:0] q;
    always @(posedge clk or negedge rst_n) if(!rst_n) q <= 32'h07531121; else
        q <= {x3^t^xt(x3^x0),x2^t^xt(x2^x3),x1^t^xt(x1^x2),x0^t^xt(x0^x1)};
    assign y=q^k;
endmodule
"#;

const SHA: &str = r#"
module top(input clk,rst_n,input [31:0] a,b,c,d,e,f,g,h,w,k,output [31:0] na,ne);
    wire [31:0] s0={a[1:0],a[31:2]}^{a[12:0],a[31:13]}^{a[21:0],a[31:22]};
    wire [31:0] s1={e[5:0],e[31:6]}^{e[10:0],e[31:11]}^{e[24:0],e[31:25]};
    wire [31:0] ch=(e&f)^(~e&g);
    wire [31:0] maj=(a&b)^(a&c)^(b&c);
    wire [31:0] t1=h+s1+ch+k+w;
    wire [31:0] t2=s0+maj;
    reg [31:0] qa,qe;
    always @(posedge clk or negedge rst_n) if (!rst_n) begin qa<=32'h6a09e667; qe<=32'h510e527f; end
    else begin qa<=t1+t2; qe<=d+t1; end
    assign na=qa^w;
    assign ne=qe^k;
endmodule
"#;

const FSM: &str = r#"
module top(input clk,rst_n,enable,input [3:0] d,output [3:0] y,output ready);
    reg [2:0] count;
    reg [1:0] mode;
    wire write_enable=mode==2'b01;
    wire [3:0] reply;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin count <= 3'd0; mode <= 2'b00; end
        else begin
            if (enable) count <= count + 3'd1;
            case(mode)
                2'b00: if(enable) mode<=2'b01;
                2'b01: if(!enable) mode<=2'b10;
                2'b10: if(enable) mode<=2'b00;
                default: mode<=2'b00;
            endcase
        end
    end
    RAM ram(.CLK(clk),.WE(write_enable),.ADDR(count),.D(d^{count,1'b0}),.Q(reply));
    assign ready=mode==2'b10;
    assign y=reply^d;
endmodule
"#;

fn sequential_oracle(
    d: &Scratch,
    yosys: &Path,
    source: &Path,
    lib: Option<&Path>,
    ram: Option<&Path>,
    output: &Path,
) -> (Vec<String>, Vec<String>) {
    let pre = lib.map_or(String::new(), |lib| format!("read_liberty -ignore_miss_func -ignore_miss_dir -ignore_miss_data_latch -ignore_buses {}; ", quoted(lib)));
    let cut = ram.map_or(String::new(), |stub| {
        let read = if lib.is_some() {
            format!("read_verilog -lib {}; ", quoted(stub))
        } else {
            String::new()
        };
        format!("{read}hierarchy -check -top top; expose -evert top/t:RAM; ")
    });
    let ascii = output.with_extension("aag");
    let script = format!(
        "{pre}read_verilog -sv {}; {cut}hierarchy -check -top top; flatten; proc; opt; sim -clock clk -resetn rst_n -rstlen 2 -n 1 -w; async2sync; dffunmap; techmap; opt_expr; setundef -zero; aigmap; write_aiger -ascii -symbols {}",
        quoted(source),
        quoted(&ascii)
    );
    ok(d.command(yosys).args(["-q", "-p", &script]));
    // The arithmetic cases have no register feedback and need one transition
    // after reset. The feedback FSM takes four transitions to revisit idle.
    let frames = if ram.is_some() { 5 } else { 2 };
    phase8::framed_aiger(&ascii, output, frames)
}

#[test]
fn proves_rustsys_and_renamed_yosys_netlists_across_three_pdks() {
    let (Some(yosys), Some(abc)) = (external("yosys"), external("abc")) else {
        return;
    };
    let libs = (0..3).map(pdk).collect::<Option<Vec<_>>>();
    let Some(libs) = libs else { return };
    let d = Scratch::new("lec-pdks");
    let ram_lib = d.write("ram.lib", RAM_LIB);
    let ram_stub = d.write("ram.v", RAM);
    let mut cases = 0;
    let mut inversions = 0;
    let mut renames = 0;
    for (name, body, macro_case) in [
        ("alu", ALU, false),
        ("aes_column", AES_COLUMN, false),
        ("sha256", SHA, false),
        ("fsm_sram", FSM, true),
    ] {
        let gold = d.write(
            &format!("{name}.sv"),
            format!("{}{body}", if macro_case { RAM } else { "" }),
        );
        let gate = d.path(&format!("{name}-reference.aig"));
        let oracle_ports = sequential_oracle(
            &d,
            &yosys,
            &gold,
            None,
            macro_case.then_some(ram_stub.as_path()),
            &gate,
        );
        for (index, lib) in libs.iter().enumerate() {
            let pdk = phase8::PDKS[index].0;
            let native = d.path(&format!("{name}-{pdk}-native.v"));
            let mapped = d.path(&format!("{name}-{pdk}-yosys.v"));
            let mut synth = d.cli();
            synth
                .args(["synth", "--top", "top", "--effort", "low", "--lib"])
                .arg(lib);
            let mut proof_libs = vec![lib.as_path()];
            if macro_case {
                synth.arg("--lib").arg(&ram_lib);
                proof_libs.push(ram_lib.as_path());
            }
            ok(synth.arg("--out").arg(&native).arg(&gold));
            let script = format!(
                "read_verilog -sv {}; synth -top top -flatten -noabc; dfflibmap -liberty {}; abc -liberty {}; clean; rename -hide w:*; write_verilog -noattr -noexpr {}",
                quoted(&gold),
                quoted(lib),
                quoted(lib),
                quoted(&mapped)
            );
            ok(d.command(&yosys).args(["-q", "-p", &script]));
            for (flow, netlist) in [("native", &native), ("yosys", &mapped)] {
                let start = Instant::now();
                let result = lec(&d, &gold, netlist, &proof_libs, &["--timeout-secs", "8"]);
                let elapsed = start.elapsed();
                eprintln!(
                    "LEC {pdk} {name} {flow}: {:.2} ms {}",
                    elapsed.as_secs_f64() * 1000.0,
                    json(&result)
                );
                let report = equivalent(&result);
                assert!(
                    elapsed < Duration::from_secs(8),
                    "{name} / {pdk} / {flow}: {elapsed:?}"
                );
                assert!(report["matched_state_bits"].as_u64().unwrap() > 0);
                if flow == "yosys" {
                    inversions += report["inverted_state_bits"].as_u64().unwrap();
                    renames += report["renamed_state_bits"].as_u64().unwrap();
                }
                let aig = d.path(&format!("{name}-{pdk}-{flow}.aig"));
                let ports = sequential_oracle(
                    &d,
                    &yosys,
                    netlist,
                    Some(lib),
                    macro_case.then_some(ram_stub.as_path()),
                    &aig,
                );
                assert_eq!(oracle_ports, ports, "{name} / {pdk} / {flow}");
                phase8::abc_cec(&d, &abc, &aig, &gate);
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 24);
    assert!(inversions > 0 && renames > 0);
    eprintln!(
        "LEC: {cases}/24 proofs and reset-frame ABC comparisons, {renames} renamed and {inversions} inverted Yosys state bits"
    );
}

#[test]
fn proves_duplicated_dead_constant_and_reencoded_state() {
    let d = Scratch::new("lec-state-map");
    let lib = d.write("cells.lib", CELLS);
    let reference = d.write(
        "duplicates.sv",
        r#"module top(input clk,rst_n,a,b,output y,z,k);
        reg s,constant;
        always @(posedge clk or negedge rst_n) begin
            if(!rst_n) begin s<=1'b0;constant<=1'b1;end
            else begin s<=a;constant<=1'b1;end
        end
        assign y=s^b;
        assign z=s&b;
        assign k=constant;
    endmodule"#,
    );
    let implementation = d.write(
        "duplicates.v",
        r#"module top(input clk,rst_n,a,b,output y,z,k);
        wire s0,s1,dead,unused;
        DCLR copy0(.CLK(clk),.RN(rst_n),.D(a),.Q(s0));
        DCLR copy1(.CLK(clk),.RN(rst_n),.D(a),.Q(s1));
        DCLR dead_state(.CLK(clk),.RN(rst_n),.D(dead),.Q(unused));
        INV toggle(.A(unused),.Y(dead));
        XOR2 out0(.A(s0),.B(b),.Y(y));
        AND2 out1(.A(s1),.B(b),.Y(z));
        TIEHI out2(.Y(k));
    endmodule"#,
    );
    let report = equivalent(&lec(&d, &reference, &implementation, &[&lib], &[]));
    assert_eq!(report["duplicated_state_bits"], 1);
    assert_eq!(report["renamed_state_bits"], 1);
    assert_eq!(report["reset_reachable"], true);

    let gold = d.write(
        "binary.sv",
        r#"module top(input clk,rn,a,output y,z);
      localparam IDLE=3'd0, A=3'd3, B=3'd5, C=3'd6;
      reg [2:0] s;
      always @(posedge clk or negedge rn)
        if (!rn) s <= IDLE;
        else case (s)
          IDLE: s <= a ? A : IDLE;
          A: s <= B;
          B: s <= a ? C : IDLE;
          C: s <= IDLE;
          default: s <= IDLE;
        endcase
      assign y = s == C;
      assign z = s == B;
    endmodule"#,
    );
    let gate_text = r#"module top(input clk,rn,a,output y,z);
      wire n,fa,fb,fc,nn,da,dc,dn;
      not (nn,n);
      and (da,nn,a);
      and (dc,fb,a);
      or (dn,da,fa,dc);
      DCLR s0(.CLK(clk),.RN(rn),.D(dn),.Q(n));
      DCLR s1(.CLK(clk),.RN(rn),.D(da),.Q(fa));
      DCLR s2(.CLK(clk),.RN(rn),.D(fa),.Q(fb));
      DCLR s3(.CLK(clk),.RN(rn),.D(dc),.Q(fc));
      assign y=fc; assign z=fb;
    endmodule"#;
    let gate = d.write("onehot.v", gate_text);
    let report = equivalent(&lec(&d, &gold, &gate, &[&lib], &[]));
    assert_eq!(report["encoded_state_bits"], 3);
    assert_eq!(report["reset_reachable"], true);
    let broken = d.write(
        "broken-onehot.v",
        gate_text.replace("and (da,nn,a);", "buf (da,a);"),
    );
    let report = json(&lec(&d, &gold, &broken, &[&lib], &[]));
    assert_eq!(report["status"], "not_equivalent", "{report:#}");
    assert!(
        report["cex"]["trace"]
            .as_array()
            .is_some_and(|frames| frames.len() > 1)
    );
}

#[test]
fn unused_unknown_values_are_safe_and_live_unknowns_are_unverified() {
    let d = Scratch::new("lec-unknowns");
    let gold = d.write(
        "gold.sv",
        "module top(input a,b,output y); assign y=a&b; endmodule",
    );
    let gate = d.write(
        "gate.v",
        "module top(input a,b,output y); wire unused; assign unused=1'bx; and (y,a,b); endmodule",
    );
    equivalent(&lec(&d, &gold, &gate, &[], &[]));
    let gate = d.write(
        "gate.v",
        "module top(input a,b,output y); wire used; assign used=1'bx; and (y,a,used); endmodule",
    );
    let report = json(&lec(&d, &gold, &gate, &[], &[]));
    assert_eq!(report["status"], "unverified", "{report:#}");
}
