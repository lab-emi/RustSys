// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

//! Independent slow-corner timing and transition-relation CEC of two SRAM datapaths.
//! The oracles use the installed PDKs, or RUSTSYS_MACRO_PDK_ROOT and RUSTSYS_{STA,YOSYS,ABC}.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusteda_core::netlist::PinDir;
use rusteda_formats::{
    liberty::{self, Cell, Direction, Library},
    verilog::{
        netlist::{from_gate_netlist, pin_group, read_structural},
        write::{NlModule, NlRef, write_netlist},
    },
};
use rusteda_workspace::{BaseRev, Hash64, Invocation, JsonMap, Rev, Workspace, netlist, rlib};
use rustsys_fixtures::liberty::{Variant, library};
use serde_json::{Value, json};

struct Case {
    pdk: &'static str,
    std: &'static str,
    sram: &'static str,
    cell: &'static str,
    period: &'static str,
    word: usize,
    addr: usize,
    data: usize,
    pins: &'static str,
    connections: &'static str,
    read_logic: &'static str,
}

const IHP: Case = Case {
    pdk: "ihp-sg13g2",
    std: "sg13g2_stdcell/lib/sg13g2_stdcell_slow_1p08V_125C.lib",
    sram: "sg13g2_sram/lib/RM_IHPSG13_1P_256x64_c2_bm_bist_slow_1p08V_125C.lib",
    cell: "RM_IHPSG13_1P_256x64_c2_bm_bist",
    period: "8.5",
    word: 64,
    addr: 8,
    data: 64,
    pins: "input A_CLK, A_MEN, A_WEN, A_REN, A_DLY, A_BIST_CLK, A_BIST_EN,
           input A_BIST_MEN, A_BIST_WEN, A_BIST_REN,
           input [7:0] A_ADDR, A_BIST_ADDR,
           input [63:0] A_DIN, A_BM, A_BIST_DIN, A_BIST_BM,
           output [63:0] A_DOUT",
    connections: ".A_CLK(clk), .A_MEN(1'b1), .A_WEN(we), .A_REN(1'b1), .A_DLY(1'b0),
                  .A_ADDR(addr), .A_DIN(data), .A_BM(64'hffffffffffffffff), .A_DOUT(q),
                  .A_BIST_CLK(1'b0), .A_BIST_EN(1'b0), .A_BIST_MEN(1'b0), .A_BIST_WEN(1'b0),
                  .A_BIST_REN(1'b0), .A_BIST_ADDR(8'b0), .A_BIST_DIN(64'b0), .A_BIST_BM(64'b0)",
    read_logic: "wire [63:0] result = q + b_q;",
};

const GF: Case = Case {
    pdk: "gf180mcuD",
    std: "gf180mcu_fd_sc_mcu7t5v0/lib/gf180mcu_fd_sc_mcu7t5v0__ss_125C_3v00.lib",
    sram: "gf180mcu_fd_ip_sram/lib/gf180mcu_fd_ip_sram__sram512x8m8wm1__ss_125C_3v00.lib",
    cell: "gf180mcu_fd_ip_sram__sram512x8m8wm1",
    period: "65",
    word: 32,
    addr: 9,
    data: 8,
    pins: "input CLK, CEN, GWEN, input [8:0] A, input [7:0] D, WEN, output [7:0] Q",
    connections: ".CLK(clk), .CEN(1'b0), .GWEN(we), .A(addr), .D(data), .WEN(8'b0), .Q(q)",
    read_logic: "wire [31:0] first = q + b_q;
                 wire [31:0] second = (first ^ a_q) + {b_q[30:0],1'b0};
                 wire [31:0] third = ({second[12:0],second[31:13]} ^ b_q) + a_q;
                 wire [31:0] result = (third ^ a_q) + {b_q[27:0],b_q[31:28]};",
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("macro-timing-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tool(key: &str, name: &str) -> Option<PathBuf> {
    if let Some(path) = env::var_os(key).map(PathBuf::from) {
        assert!(path.is_file(), "{key}: {}", path.display());
        return Some(path.canonicalize().unwrap());
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    let path = env::var_os("PATH").unwrap_or_default();
    home.iter()
        .map(|h| h.join("bin"))
        .chain(env::split_paths(&path))
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .map(|path| path.canonicalize().unwrap())
}

fn pdk_candidates(root: &Path, pdk: &str) -> Vec<PathBuf> {
    let mut out = vec![root.join(pdk)];
    if let Ok(entries) = fs::read_dir(root) {
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if !child.is_dir() {
                continue;
            }
            if let Ok(revs) = fs::read_dir(&child) {
                let mut rev_dirs: Vec<PathBuf> = revs.flatten().map(|e| e.path()).collect();
                rev_dirs.sort();
                for rev in rev_dirs {
                    out.push(rev.join("root").join(pdk));
                    out.push(rev.join("root").join("share").join("pdk").join(pdk));
                }
            }
        }
    }
    out
}

fn libraries(case: &Case) -> Option<[PathBuf; 2]> {
    let paths = |pdk_dir: &Path| {
        let base = pdk_dir.join("libs.ref");
        [base.join(case.std), base.join(case.sram)]
    };
    if let Some(root) = env::var_os("RUSTSYS_MACRO_PDK_ROOT") {
        let libs = pdk_candidates(Path::new(&root), case.pdk)
            .into_iter()
            .map(|p| paths(&p))
            .find(|libs| libs.iter().all(|l| l.is_file()));
        assert!(libs.is_some(), "missing PDK {} under {:?}", case.pdk, root);
        return libs;
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    env::var_os("PDK_ROOT")
        .map(PathBuf::from)
        .into_iter()
        .chain(home.into_iter().map(|h| h.join("pdks")))
        .flat_map(|p| pdk_candidates(&p, case.pdk))
        .map(|p| paths(&p))
        .find(|libs| libs.iter().all(|l| l.is_file()))
}

fn run(dir: &Path, tool: &Path, args: &[&str]) -> Output {
    Command::new(tool)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn checked(out: Output) -> String {
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{}\n{stdout}\n{stderr}", out.status);
    for code in ["S0134", "W0002"] {
        assert!(
            !stdout.contains(code) && !stderr.contains(code),
            "{stdout}\n{stderr}"
        );
    }
    stdout
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustsys"))
        .current_dir(dir)
        .args(["--threads", "2", "--quiet"])
        .args(args)
        .output()
        .unwrap()
}

fn rtl(case: &Case, dir: &Path) {
    let blackbox = format!("module {}({}); endmodule\n", case.cell, case.pins);
    let logic = format!(
        "module top(input clk, we, input [{w}:0] a, b, output reg [{w}:0] a_q, b_q, y);
          wire [{w}:0] sum = a_q + b_q;
          wire [{a}:0] addr = sum[{w}:{lo}];
          wire [{d}:0] data = sum[{d}:0] ^ a_q[{d}:0];
          wire [{d}:0] q;
          {cell} ram({connections});
          {read_logic}
          always @(posedge clk) begin
              a_q <= a;
              b_q <= b;
              y <= result;
          end
        endmodule\n",
        w = case.word - 1,
        a = case.addr - 1,
        lo = case.word - case.addr,
        d = case.data - 1,
        cell = case.cell,
        connections = case.connections,
        read_logic = case.read_logic
    );
    fs::write(dir.join("blackbox.v"), &blackbox).unwrap();
    fs::write(dir.join("logic.sv"), &logic).unwrap();
    fs::write(dir.join("top.sv"), blackbox + &logic).unwrap();
}

fn synth(dir: &Path, stem: &str, period: Option<&str>) {
    let output = format!("{stem}.v");
    let mut args = vec![
        "synth", "--lib", "std.lib", "--lib", "sram.lib", "--goal", "delay", "--out", &output,
    ];
    if let Some(period) = period {
        args.extend(["--timing-period", period]);
    }
    args.push("top.sv");
    checked(cli(dir, &args));
}

#[derive(Debug)]
struct Timing {
    slack: f64,
    fmax: f64,
    drvs: [u32; 3],
}

fn opensta(dir: &Path, sta: &Path, stem: &str, period: &str) -> Timing {
    let script = format!(
        "set sta_continue_on_error 0
set sta_report_default_digits 6
if {{[catch {{
    read_liberty std.lib
    read_liberty sram.lib
    read_verilog {stem}.v
    link_design top
    create_clock -name clk -period {period} [get_ports clk]
    set_clock_transition 0.1 [all_clocks]
    set_input_transition 0.1 [all_inputs]
    set_input_delay 0 -clock clk [delete_from_list [all_inputs] [get_ports clk]]
    set_output_delay 0 -clock clk [all_outputs]
    set_load 0.01 [all_outputs]
    report_worst_slack -max
    report_clock_min_period -clocks [all_clocks]
    puts \"DRVS [sta::max_capacitance_violation_count] [sta::max_slew_violation_count] [sta::max_fanout_violation_count]\"
    set ram [get_cells ram]
    set regs [delete_from_list [all_registers -cells] $ram]
    foreach {{start end}} [list $ram $regs $regs $ram $regs $regs] {{
        if {{[llength [find_timing_paths -path_delay max -from $start -to $end]] == 0}} {{
            error \"missing constrained path between SRAM and register endpoints\"
        }}
    }}
}} message]}} {{
    puts stderr \"ERROR: $message\"
    exit 2
}}
"
    );
    fs::write(dir.join("timing.tcl"), script).unwrap();
    let out = run(dir, sta, &["-no_init", "-no_splash", "-exit", "timing.tcl"]);
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = checked(out);
    assert!(
        !text.contains("Warning") && !text.contains("Error"),
        "{text}"
    );
    let field = |key| {
        text.lines()
            .find_map(|line| line.split_once(key).map(|(_, v)| v))
    };
    let number = |key| {
        field(key)
            .unwrap_or_else(|| panic!("{key}: {text}"))
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<f64>()
            .unwrap()
    };
    let drvs = field("DRVS ")
        .unwrap()
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let (slack, fmax) = (number("worst slack max "), number("fmax = "));
    assert!(
        slack.is_finite() && fmax.is_finite() && fmax > 0.0,
        "{text}"
    );
    Timing { slack, fmax, drvs }
}

fn cache_lib(txn: &mut rusteda_workspace::Txn, ws: &Workspace, dir: &Path, name: &str) -> Library {
    let text = fs::read_to_string(dir.join(name)).unwrap();
    let lib = liberty::read_text(&text, name).unwrap();
    let hash = Hash64::of(text.as_bytes());
    let cached = ws
        .cache()
        .put_library(
            &lib.name,
            text.as_bytes(),
            rlib::KIND,
            rlib::VERSIONS,
            |_| rlib::encode_with_source(&lib, hash),
        )
        .unwrap();
    txn.add_library(cached.entry("default", name.to_string()))
        .unwrap();
    lib
}

/// The workspace stores individual pins. Rebuild the native Verilog port groups
/// for the external tools using only the committed connectivity and the PDK.
fn write_workspace_verilog(mut nl: NlModule, cell: &Cell, dir: &Path) {
    let ram = nl.instances.iter_mut().find(|i| i.name == "ram").unwrap();
    assert_eq!(ram.cell, cell.name);
    let buses: BTreeSet<_> = cell
        .pins
        .iter()
        .filter_map(|p| p.name.split_once('[').map(|(base, _)| base))
        .collect();
    let mut conns: BTreeMap<_, _> = std::mem::take(&mut ram.conns).into_iter().collect();
    for bus in buses {
        let members = pin_group(
            cell.pins
                .iter()
                .enumerate()
                .map(|(i, p)| (i as u32, p.name.as_str())),
            bus,
        )
        .unwrap();
        let wire = format!("oracle_{bus}");
        let width = members.len() as u32;
        nl.wires.push((wire.clone(), Some(width)));
        for (i, p) in members.into_iter().zip((0..width).rev()) {
            let pin = &cell.pins[i as usize];
            let orig = conns.remove(&pin.name).unwrap();
            let bit = NlRef::Bit(wire.clone(), p);
            nl.assigns.push(if pin.direction == Direction::Output {
                (orig, bit)
            } else {
                (bit, orig)
            });
        }
        ram.conns.push((bus.into(), NlRef::Net(wire)));
    }
    ram.conns.extend(conns);
    fs::write(dir.join("optimized.v"), write_netlist(&nl)).unwrap();
}

fn opt_timing(case: &Case, dir: &Path) -> Value {
    let inv = Invocation::new("rusteda", "0.1.0", "seed SRAM timing case", ["rusteda"]);
    let ws = Workspace::init(dir.join("ws"), &inv).unwrap().workspace;
    let mut txn = ws.begin(BaseRev::parse("rev0").unwrap(), &inv).unwrap();
    let std = cache_lib(&mut txn, &ws, dir, "std.lib");
    let sram = cache_lib(&mut txn, &ws, dir, "sram.lib");
    txn.commit(JsonMap::new()).unwrap();

    let net = fs::read_to_string(dir.join("timed.v")).unwrap();
    let g = read_structural(&net, "timed.v", &|name| {
        let cell = sram
            .cells
            .iter()
            .chain(&std.cells)
            .find(|c| c.name == name)?;
        Some(
            cell.pins
                .iter()
                .filter_map(|p| {
                    let dir = match p.direction {
                        Direction::Input => PinDir::Input,
                        Direction::Output => PinDir::Output,
                        Direction::Inout => PinDir::Inout,
                        Direction::Internal => return None,
                    };
                    Some((p.name.clone(), dir))
                })
                .collect(),
        )
    })
    .unwrap();
    let mut txn = ws.begin(BaseRev::parse("rev1").unwrap(), &inv).unwrap();
    let upstream = txn.upstream(&["libraries"]).unwrap();
    netlist::add_to_txn(&mut txn, &g.freeze(), upstream).unwrap();
    let base = txn.commit(JsonMap::new()).unwrap().rev.to_string();
    let report: Value = serde_json::from_str(&checked(cli(
        dir,
        &[
            "-w",
            "ws",
            "--format",
            "json",
            "opt-timing",
            "--base-rev",
            &base,
            "--timing-period",
            case.period,
            "--max-iters",
            "8",
            "--stop-when",
            "no-improvement",
        ],
    )))
    .unwrap();
    let rev = Rev::parse(report["new_rev"].as_str().unwrap()).unwrap();
    let updated = ws.revision(rev).unwrap();
    let g = netlist::thaw_rev(&updated).unwrap();
    let nl = from_gate_netlist(&g).unwrap();
    write_workspace_verilog(
        nl,
        sram.cells.iter().find(|c| c.name == case.cell).unwrap(),
        dir,
    );
    report
}

/// Yosys cuts both sides of the SRAM and normalizes the mapped flops against
/// the original standard-cell Liberty. Each matching visible Q becomes an
/// arbitrary state input and its next value becomes a proof output.
fn transition(case: &Case, dir: &Path, yosys: &Path, stem: &str, source: &str) {
    let script = format!(
        "read_liberty -ignore_miss_func -ignore_miss_dir -ignore_miss_data_latch std.lib
         read_verilog -lib blackbox.v
         read_verilog -sv {source}
         hierarchy -check -top top
         proc
         flatten -noscopeinfo
         expose -evert t:{cell}
         techmap
         opt_expr
         opt_dff
         opt_merge
         opt_clean
         check -assert
         write_json {stem}.json",
        cell = case.cell,
    );
    fs::write(dir.join("transition.ys"), script).unwrap();
    checked(run(dir, yosys, &["-Q", "-T", "-s", "transition.ys"]));

    let file = dir.join(format!("{stem}.json"));
    let mut design: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let module = &mut design["modules"]["top"];
    let clock = module["ports"]["clk"]["bits"].clone();
    let mut flops = BTreeMap::new();
    module["cells"].as_object_mut().unwrap().retain(|_, cell| {
        if cell["type"] != "$_DFF_P_" {
            return true;
        }
        let pins = &cell["connections"];
        assert_eq!(pins["C"], clock);
        assert!(
            flops
                .insert(pins["Q"][0].as_u64().unwrap(), pins["D"][0].clone())
                .is_none()
        );
        false
    });
    for name in ["a_q", "b_q", "y"] {
        let port = &mut module["ports"][name];
        let bits = port["bits"].as_array().unwrap();
        assert_eq!(bits.len(), case.word);
        let next: Vec<_> = bits
            .iter()
            .map(|b| flops.remove(&b.as_u64().unwrap()).unwrap())
            .collect();
        assert_eq!(port["direction"], "output");
        port["direction"] = json!("input");
        module["ports"][format!("{name}__next")] = json!({"direction": "output", "bits": next});
    }
    assert!(flops.is_empty());
    assert!(
        module["ports"]
            .as_object()
            .unwrap()
            .keys()
            .any(|p| p.starts_with("ram."))
    );
    fs::write(file, serde_json::to_vec(&design).unwrap()).unwrap();

    let script = format!(
        "read_json {stem}.json; hierarchy -check -top top; aigmap; opt_clean; check -assert;
         write_aiger -symbols -map {stem}.map {stem}.aig"
    );
    checked(run(dir, yosys, &["-Q", "-T", "-p", &script]));
}

fn compare(case: &Case) {
    let (Some([std, sram]), Some(sta), Some(yosys), Some(abc)) = (
        libraries(case),
        tool("RUSTSYS_STA", "sta"),
        tool("RUSTSYS_YOSYS", "yosys"),
        tool("RUSTSYS_ABC", "abc"),
    ) else {
        eprintln!("{} macro timing oracle inputs unavailable", case.pdk);
        return;
    };
    let tmp = Scratch::new(case.pdk);
    let dir = &tmp.0;
    assert_eq!(checked(run(dir, &sta, &["-version"])).trim(), "3.2.0");
    fs::copy(std, dir.join("std.lib")).unwrap();
    fs::copy(sram, dir.join("sram.lib")).unwrap();
    rtl(case, dir);
    synth(dir, "base", None);
    synth(dir, "timed", Some(case.period));
    synth(dir, "repeat", Some(case.period));
    assert_eq!(
        fs::read(dir.join("timed.v")).unwrap(),
        fs::read(dir.join("repeat.v")).unwrap()
    );
    let opt = opt_timing(case, dir);
    let metrics = &opt["metrics"];
    assert!(opt["iterations_run"].as_u64().unwrap() > 0, "{opt}");
    assert!(
        metrics["estimated_slack_ns"].as_f64().unwrap()
            >= metrics["estimated_slack_before_ns"].as_f64().unwrap(),
        "{opt}"
    );

    let base = opensta(dir, &sta, "base", case.period);
    let timed = opensta(dir, &sta, "timed", case.period);
    let optimized = opensta(dir, &sta, "optimized", case.period);
    for (stage, timing) in [("synth", &timed), ("opt-timing", &optimized)] {
        assert!(
            timing.slack > base.slack && timing.fmax > base.fmax,
            "{} {stage} {base:?} {timing:?}",
            case.pdk
        );
        assert_eq!(timing.drvs, [0; 3], "{} {stage}", case.pdk);
    }
    assert!(
        optimized.slack > timed.slack && optimized.fmax > timed.fmax,
        "{} opt-timing {timed:?} {optimized:?}",
        case.pdk
    );
    eprintln!(
        "{} at {} ns: baseline {base:?}, synth {timed:?}, opt-timing {optimized:?}, {} iterations",
        case.pdk, case.period, opt["iterations_run"]
    );

    transition(case, dir, &yosys, "reference", "logic.sv");
    for stem in ["timed", "optimized"] {
        transition(case, dir, &yosys, stem, &format!("{stem}.v"));
        assert_eq!(
            fs::read(dir.join("reference.map")).unwrap(),
            fs::read(dir.join(format!("{stem}.map"))).unwrap()
        );
        let command = format!("&cec -T 20 -C 2000000 reference.aig {stem}.aig");
        let result = checked(run(dir, &abc, &["-c", &command]));
        assert!(result.contains("Networks are equivalent."), "{result}");
        eprintln!("{} {stem} ABC CEC proven", case.pdk);
    }
}

#[test]
fn ihp_sg13g2_sram_timing_and_equivalence() {
    compare(&IHP);
}

#[test]
fn gf180mcud_sram_timing_and_equivalence() {
    compare(&GF);
}

#[test]
fn missing_macro_liberty_is_coded_under_a_timing_period() {
    let dir = Scratch::new("missing-sram");
    fs::write(dir.0.join("std.lib"), library(Variant::Full)).unwrap();
    fs::write(
        dir.0.join("top.sv"),
        "module RAM(input D, output Q); endmodule
         module top(input a, output y); RAM ram(.D(a), .Q(y)); endmodule",
    )
    .unwrap();
    let out = cli(
        &dir.0,
        &[
            "synth",
            "--lib",
            "std.lib",
            "--goal",
            "delay",
            "--timing-period",
            "1",
            "--out",
            "mapped.v",
            "top.sv",
        ],
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        !out.status.success() && stderr.contains("error[S0134]"),
        "{stderr}"
    );
}
