// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

#![deny(unsafe_code)]

#[path = "common/phase8.rs"]
mod support;

use std::fs;
use std::path::{Path, PathBuf};

use rusteda_formats::liberty;
use rusteda_workspace::Hash64;
use rustsys::{Sources, SynthOptions, elab::ResourceLimits, synthesize};
use rustsys_fixtures::liberty::{Variant, library};
use serde_json::Value;
use support::{PDKS, Scratch, external, json, ok, pdk, string};

const READ_FIRST: &str = "
  always @(posedge clk) if (en) begin
    if (we) mem[addr] <= din;
    dout <= mem[addr];
  end";

const SPLIT: &str = "
  always @(posedge clk) if (we) mem[waddr] <= din;
  always @(posedge clk) if (en) dout <= mem[raddr];";

const BYTE_MASK: &str = "
  integer lane;
  always @(posedge clk) if (we)
    for (lane = 0; lane < W/8; lane = lane + 1)
      if (wmask[lane]) mem[waddr][lane * 8 +: 8] <= din[lane * 8 +: 8];
  always @(posedge clk) if (en) dout <= mem[raddr];";

const WRITE_FIRST: &str = "
  always @(posedge clk) if (!en) begin
    if (we == 1'b0) begin
      mem[addr] <= din;
      dout <= din;
    end else begin
      dout <= mem[addr];
    end
  end";

const BIT_MASK_WRITE_FIRST: &str = "
  always @(posedge clk) if (en) begin
    if (we)
      for (int bit_idx = 0; bit_idx < W; bit_idx++)
        if (wmask[bit_idx]) mem[addr][bit_idx] = din[bit_idx];
    dout <= mem[addr];
  end";

struct Case {
    name: &'static str,
    width: u32,
    mask_bits: u32,
    granularity: u32,
    kind: &'static str,
    read_policy: &'static str,
    active_low: bool,
    body: &'static str,
}

const CASES: &[Case] = &[
    Case {
        name: "single_read_first",
        width: 32,
        mask_bits: 1,
        granularity: 32,
        kind: "1p",
        read_policy: "read_first",
        active_low: false,
        body: READ_FIRST,
    },
    Case {
        name: "split_read_first",
        width: 16,
        mask_bits: 1,
        granularity: 16,
        kind: "1r1w",
        read_policy: "read_first",
        active_low: false,
        body: SPLIT,
    },
    Case {
        name: "split_byte_mask",
        width: 32,
        mask_bits: 4,
        granularity: 8,
        kind: "1r1w",
        read_policy: "read_first",
        active_low: false,
        body: BYTE_MASK,
    },
    Case {
        name: "single_write_first",
        width: 32,
        mask_bits: 1,
        granularity: 32,
        kind: "1p",
        read_policy: "write_first",
        active_low: true,
        body: WRITE_FIRST,
    },
    Case {
        name: "single_bit_mask_write_first",
        width: 32,
        mask_bits: 32,
        granularity: 1,
        kind: "1p",
        read_policy: "write_first",
        active_low: false,
        body: BIT_MASK_WRITE_FIRST,
    },
];

impl Case {
    fn rtl(&self) -> String {
        format!(
            "module memory_top #(parameter W = {width})(input clk, en, we,
                input [5:0] addr, raddr, waddr, input [W-1:0] din,
                input [{mask}:0] wmask, output reg [W-1:0] dout);
               reg [W-1:0] mem [0:63];
               {body}
             endmodule\n",
            width = self.width,
            mask = self.mask_bits - 1,
            body = self.body,
        )
    }

    fn bench(&self) -> String {
        let en = if self.active_low { "~en" } else { "en" };
        let we = if self.active_low { "~we" } else { "we" };
        let ports = format!(
            ".clk(clk), .en({en}), .we({we}), .addr(addr), .raddr(raddr),
             .waddr(waddr), .din(din), .wmask(wmask)"
        );
        format!(
            r#"`timescale 1ns/1ps
module tb;
  reg clk = 0;
  reg en, we;
  reg [5:0] addr, raddr, waddr;
  reg [{data_msb}:0] din;
  reg [{mask_msb}:0] wmask;
  wire [{data_msb}:0] golden, inferred, flops;
  rtl_memory reference_memory({ports}, .dout(golden));
  memory_top inferred_memory({ports}, .dout(inferred));
  flop_memory mapped_registers({ports}, .dout(flops));
  integer cycle = 0;
  integer compared = 0;
  integer i;
  reg [31:0] random_state = 32'hb8e3f290;

  function [31:0] next_random(input [31:0] x);
    reg [31:0] v;
    begin
      v = x ^ (x << 13);
      v = v ^ (v >> 17);
      next_random = v ^ (v << 5);
    end
  endfunction

  task tick(input compare);
    begin
      #5 clk = 1;
      #5;
      if (compare) begin
        if (golden !== inferred || golden !== flops || (^golden === 1'bx))
          $fatal(1, "cycle %0d en=%b we=%b addr=%d raddr=%d waddr=%d mask=%h rtl=%h inferred=%h flops=%h",
                 cycle, en, we, addr, raddr, waddr, wmask, golden, inferred, flops);
        compared = compared + 1;
      end
      clk = 0;
      cycle = cycle + 1;
    end
  endtask

  initial begin
    en = 1;
    we = 1;
    wmask = '1;
    for (i = 0; i < 64; i = i + 1) begin
      addr = i;
      waddr = i;
      raddr = i;
      random_state = next_random(random_state);
      din = random_state;
      tick(0);
    end
    we = 0;
    for (i = 0; i < 64; i = i + 1) begin
      addr = i;
      raddr = i;
      tick(1);
    end
    for (i = 0; i < 256; i = i + 1) begin
      random_state = next_random(random_state);
      en = random_state[17] | random_state[22];
      we = random_state[23];
      addr = random_state[5:0];
      waddr = random_state[11:6];
      raddr = (i % 4 == 0) ? waddr : random_state[31:26];
      random_state = next_random(random_state);
      din = random_state;
      random_state = next_random(random_state);
      wmask = random_state;
      if (i % 16 == 0) begin
        en = 1;
        we = 1;
        wmask = '0;
      end
      if (i % 16 == 4) begin
        en = 1;
        we = 1;
        wmask = '1;
      end
      tick(1);
    end
    $display("PASS %0d comparisons (256 randomized), 0 mismatches", compared);
    $finish;
  end
endmodule
"#,
            data_msb = self.width - 1,
            mask_msb = self.mask_bits - 1,
        )
    }
}

fn synth_cli(
    dir: &Scratch,
    lib: &Path,
    rtl: &Path,
    netlist: &str,
    args: &[&str],
    threads: &str,
) -> (Value, String) {
    let output = ok(dir
        .cli()
        .args([
            "synth",
            "--format",
            "json",
            "--threads",
            threads,
            "--goal",
            "area",
            "--lib",
        ])
        .arg(lib)
        .arg("--out")
        .arg(dir.path(netlist))
        .args(args)
        .arg(rtl));
    (json(&output), string(&output.stderr))
}

fn cells(report: &Value) -> u64 {
    report["cells"]
        .as_object()
        .unwrap()
        .values()
        .map(|n| n.as_u64().unwrap())
        .sum::<u64>()
        - report["macro_cells"].as_u64().unwrap()
}

fn stdcell_models(index: usize, lib: &Path) -> [PathBuf; 2] {
    let (env, name, udp) = [
        ("RUSTSYS_IHP_CELLS_V", "sg13g2_stdcell.v", "sg13g2_udp.v"),
        (
            "RUSTSYS_SKY130_CELLS_V",
            "sky130_fd_sc_hd.v",
            "primitives.v",
        ),
    ][index];
    let model = std::env::var_os(env).map(PathBuf::from).unwrap_or_else(|| {
        lib.parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("verilog")
            .join(name)
    });
    assert!(
        model.is_file(),
        "missing stdcell model {}. Set {env}",
        model.display()
    );
    let primitives = model.with_file_name(udp);
    assert!(
        primitives.is_file(),
        "missing stdcell primitives {}",
        primitives.display()
    );
    [model, primitives]
}

fn live_gate(index: usize) {
    let name = PDKS[index].0;
    let required = std::env::var_os("RUSTSYS_REQUIRE_SRAM_ORACLES").is_some();
    let (Some(lib), Some(iverilog), Some(vvp)) =
        (pdk(index), external("iverilog"), external("vvp"))
    else {
        assert!(
            !required,
            "{name} SRAM gate requires the real Liberty and iverilog/vvp"
        );
        eprintln!("skipping {name} SRAM gate without its Liberty and iverilog/vvp");
        return;
    };
    let stdcells = stdcell_models(index, &lib);
    for case in CASES {
        let d = Scratch::new(&format!("sram-{name}-{}", case.name));
        let rtl = case.rtl();
        let source = d.write("memory.sv", &rtl);
        let golden = d.write(
            "golden.sv",
            rtl.replacen("module memory_top", "module rtl_memory", 1),
        );
        let (flop, _) = synth_cli(&d, &lib, &source, "flop.v", &[], "2");
        let args = ["--infer-sram", "--sram-manifest", "manifest.json"];
        let (inferred, notes) = synth_cli(&d, &lib, &source, "mapped.v", &args, "2");
        let (flop_cells, inferred_cells) = (cells(&flop), cells(&inferred));
        let (flop_area, inferred_area) = (
            flop["area"].as_f64().unwrap(),
            inferred["area"].as_f64().unwrap(),
        );
        assert_eq!(flop["macro_cells"], 0);
        assert_eq!(flop["sram_manifest"], Value::Null);
        assert_eq!(inferred["macro_cells"], 1, "{notes}");
        assert!(
            flop_cells >= inferred_cells * 10,
            "{flop_cells} vs {inferred_cells}"
        );
        assert!(
            flop_area >= inferred_area * 10.0,
            "{flop_area} vs {inferred_area}"
        );

        let verilog = fs::read(d.path("mapped.v")).unwrap();
        let manifest = fs::read(d.path("manifest.json")).unwrap();
        let manifest_json: Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(manifest_json, inferred["sram_manifest"]);
        assert_eq!(manifest_json["format"], "rustsram.infer.v1");
        let [memory] = manifest_json["macros"].as_array().unwrap().as_slice() else {
            panic!("expected one macro in {manifest_json}");
        };
        let cell = format!("rustsram_{}_64x{}", case.kind, case.width);
        assert_eq!(memory["cell_name"], cell);
        assert_eq!(memory["instance_path"], "mem");
        assert_eq!(memory["kind"], case.kind);
        assert_eq!(memory["depth"], 64);
        assert_eq!(memory["width"], case.width);
        assert_eq!(memory["bits"], 64 * case.width);
        assert_eq!(memory["read_policy"], case.read_policy);
        assert_eq!(memory["has_write_mask"], case.mask_bits > 1);
        assert_eq!(memory["mask_granularity"], case.granularity);
        let mut pins = vec!["clk", "en", "we", "wmask"];
        pins.extend(if case.kind == "1p" {
            &["addr"][..]
        } else {
            &["raddr", "waddr"]
        });
        pins.extend(["din", "dout"]);
        assert_eq!(
            memory["pins"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            pins
        );
        assert!(string(&verilog).contains(&format!("{cell} mem (")));
        let model = d.path(&format!("{cell}.v"));
        let model_text = fs::read(&model).unwrap();
        synth_cli(&d, &lib, &source, "mapped.v", &args, "1");
        assert_eq!(verilog, fs::read(d.path("mapped.v")).unwrap());
        assert_eq!(manifest, fs::read(d.path("manifest.json")).unwrap());
        assert_eq!(model_text, fs::read(&model).unwrap());

        let flop_verilog = fs::read_to_string(d.path("flop.v")).unwrap();
        let flop_verilog = d.write(
            "flop.v",
            flop_verilog.replacen("module memory_top", "module flop_memory", 1),
        );
        let bench = d.write("tb.sv", case.bench());
        let compiled = d.path("run.vvp");
        let compile = d
            .command(&iverilog)
            .args(["-g2012", "-DFUNCTIONAL", "-DUNIT_DELAY=", "-s", "tb", "-o"])
            .arg(&compiled)
            .args([bench, golden, d.path("mapped.v"), flop_verilog, model])
            .args(&stdcells)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "iverilog failed for {name} {}\n{}",
            case.name,
            string(&compile.stderr)
                .lines()
                .take(20)
                .collect::<Vec<_>>()
                .join("\n")
        );
        let simulation = ok(d.command(&vvp).arg(compiled));
        let stdout = string(&simulation.stdout);
        assert!(
            stdout.contains("PASS 320 comparisons (256 randomized), 0 mismatches"),
            "{stdout}"
        );
        eprintln!(
            "{name} {}: cells {flop_cells} -> {inferred_cells}, area {flop_area:.9} -> {inferred_area:.9}, 320 comparisons, 0 mismatches; netlist {}, manifest {}",
            case.name,
            Hash64::of(&verilog),
            Hash64::of(&manifest)
        );
    }
}

#[test]
fn ihp_synthesis_and_simulation() {
    live_gate(0);
}

#[test]
fn sky130_synthesis_and_simulation() {
    live_gate(1);
}

#[test]
fn conservative_fallback_matches_register_synthesis() {
    let d = Scratch::new("sram-fallback");
    let lib = d.write("cells.lib", library(Variant::Full));
    let header = "module top(input clk, rst_n, en, we, input [3:0] addr,
        input [31:0] din, output reg [31:0] dout, output reg pulse);
        reg [31:0] mem [0:15];";
    let cases = [
        (
            "threshold",
            READ_FIRST,
            "600",
            "below the SRAM size threshold",
        ),
        (
            "async_reset",
            "always @(posedge clk or negedge rst_n) begin
           if (!rst_n) begin
             for (int i = 0; i < 16; i++) mem[i] <= 0;
             dout <= 0;
           end else if (en) begin
             if (we) mem[addr] <= din;
             dout <= mem[addr];
           end
         end",
            "512",
            "isolated, single-clock synchronous read/write template",
        ),
        (
            "async_read",
            "always @(posedge clk) if (we) mem[addr] <= din;
           always @* dout = mem[addr];",
            "512",
            "isolated, single-clock synchronous read/write template",
        ),
        (
            "extra_access",
            "always @(posedge clk) if (en) begin
           if (we) begin
             mem[addr] <= din;
             mem[addr ^ 1] <= din;
           end
           dout <= mem[addr];
         end",
            "512",
            "uniform, disjoint masked lanes",
        ),
        (
            "side_effect",
            "always @(posedge clk) begin
           pulse <= we;
           if (en) begin
             if (we) mem[addr] <= din;
             dout <= mem[addr];
           end
         end",
            "512",
            "read-during-write behavior is unsupported",
        ),
    ];
    for (name, body, minimum, diagnostic) in cases {
        let rtl = d.write(
            &format!("{name}.sv"),
            format!("{header}\n{body}\nendmodule"),
        );
        let (base, _) = synth_cli(&d, &lib, &rtl, "base.v", &[], "2");
        let (inferred, notes) = synth_cli(
            &d,
            &lib,
            &rtl,
            "inferred.v",
            &[
                "--infer-sram",
                "--sram-min-bits",
                minimum,
                "--sram-manifest",
                "fallback.json",
            ],
            "2",
        );
        assert!(notes.contains(diagnostic), "{name}: {notes}");
        assert!(base["state_bits_rtl"].as_u64().unwrap() >= 512);
        assert_eq!(inferred["sram_manifest"]["macros"], serde_json::json!([]));
        assert_eq!(inferred["macro_cells"], 0);
        assert_eq!(
            fs::read(d.path("base.v")).unwrap(),
            fs::read(d.path("inferred.v")).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn inference_bypasses_array_allocation_under_elaboration_budget() {
    let lib = liberty::read_text(&library(Variant::Full), "cells.lib").unwrap();
    let rtl = format!(
        "module top(input clk, en, we, input [12:0] addr, input [31:0] din,
        output reg [31:0] dout);
        reg [31:0] mem [0:8191];
        {READ_FIRST}
        endmodule"
    );
    let src = Sources::Texts(vec![("large.sv".into(), rtl)]);
    let mut options = SynthOptions {
        elab_limits: ResourceLimits {
            aig_nodes: 512,
            ..ResourceLimits::default()
        },
        ..SynthOptions::default()
    };
    let err = synthesize(&src, std::slice::from_ref(&lib), &options).unwrap_err();
    assert!(
        err.messages
            .iter()
            .any(|m| m.contains("elaboration AIG node budget"))
    );
    options.infer_sram = true;
    let out = synthesize(&src, &[lib], &options).unwrap();
    assert_eq!(out.report.state_bits_rtl, 0);
    assert_eq!(out.report.sram_manifest.unwrap().macros[0].bits, 8192 * 32);
    assert!(out.text.contains("rustsram_1p_8192x32 mem ("));
}

#[test]
fn hierarchy_and_same_geometry_share_a_model_but_dotted_access_falls_back() {
    let d = Scratch::new("sram-hierarchy");
    let lib = d.write("cells.lib", library(Variant::Full));
    let a = CASES[0].rtl().replace("memory_top", "a_memory");
    let b = CASES[3].rtl().replace("memory_top", "b_memory");
    let top = "module top(input clk, en, we, input [5:0] addr, input [31:0] din,
          output [31:0] out_a, out_b, probe);
          a_memory a(.clk(clk), .en(en), .we(we), .addr(addr), .din(din), .dout(out_a));
          b_memory b(.clk(clk), .en(en), .we(we), .addr(addr), .din(din), .dout(out_b));";
    let rtl = d.write(
        "hierarchy.sv",
        format!("{a}\n{b}\n{top}\nassign probe = out_a;\nendmodule\n"),
    );
    let args = ["--infer-sram", "--sram-manifest", "hierarchy.json"];
    let (report, _) = synth_cli(&d, &lib, &rtl, "mapped.v", &args, "2");
    let manifest = report["sram_manifest"]["macros"].as_array().unwrap();
    assert_eq!(manifest.len(), 2);
    assert_eq!(manifest[0]["instance_path"], "a.mem");
    assert_eq!(manifest[1]["instance_path"], "b.mem");
    assert_eq!(manifest[0]["read_policy"], "read_first");
    assert_eq!(manifest[1]["read_policy"], "write_first");
    let model = fs::read_to_string(d.path("rustsram_1p_64x32.v")).unwrap();
    assert_eq!(model.matches("module rustsram_1p_64x32(").count(), 1);
    let rtl = d.write(
        "hierarchy.sv",
        format!("{a}\n{b}\n{top}\nassign probe = a.mem[addr];\nendmodule\n"),
    );
    let (report, notes) = synth_cli(&d, &lib, &rtl, "mapped.v", &args, "2");
    assert_eq!(report["macro_cells"], 0);
    assert!(notes.contains("kept register synthesis for 'a.mem'"));
}
