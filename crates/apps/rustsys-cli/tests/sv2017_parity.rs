// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: 2026 RustSys contributors

#![deny(unsafe_code)]

#[path = "common/phase8.rs"]
mod phase8;

use std::path::Path;

use phase8::{Scratch, abc_cec, canonical_aiger, external, ok, pdk, quoted, string};
use rustsys_fixtures::liberty::{Variant, library};

const INTERFACE: &str = r#"
interface bus_if #(parameter int W = 8)(input wire v);
    logic [W-1:0] data;
    modport master (output data);
    modport slave (input data, v);
endinterface
module drive(input [3:0] d,bus_if.master b);
    assign b.data = d ^ 4'ha;
endmodule
module sample(bus_if.slave b,output [3:0] q);
    assign q = b.v ? b.data : 4'd0;
endmodule
module bridge(bus_if.slave b,output [3:0] q);
    sample u(.b(b),.q(q));
endmodule
module top(input [3:0] a,input valid,output [3:0] y);
    bus_if #(.W(4)) channel(valid);
    drive m(.d(a),.b(channel.master));
    bridge s(.b(channel.slave),.q(y));
endmodule
"#;

const INTERFACE_ARRAYS: &str = r#"
interface stream #(parameter int W = 4) (input wire en);
    logic [W-1:0] data;
    modport master (output data);
    modport slave (input data, en);
endinterface
module drive(input [3:0] a, stream.master b);
    assign b.data = a;
endmodule
module sample(stream.slave b[2], input select, output [7:0] y);
    const logic [1:0][3:0] masks = {4'h5, 4'h9};
    wire other = ~select;
    assign y[7:4] = b[0].en ? b[0].data ^ masks[select] : 4'd0;
    assign y[3:0] = b[1].en ? b[1].data ^ masks[other] : 4'd0;
endmodule
module top(input [15:0] a, input valid, select, output [7:0] y);
    stream #(.W(4)) lanes[4](valid);
    for (genvar i=0;i<4;i++) begin : gen_lanes
        drive u(.a(a[i*4+:4]), .b(lanes[i]));
    end
    sample u(.b(lanes[1:2]), .select(select), .y(y));
endmodule
"#;

const ARRAYS: &str = r#"
module leaf(input [2:0] a,input en,output [2:0] y);
    assign y=en ? {a[0],a[2:1]} : 3'b000;
endmodule
module top(input [8:0] d,input en,input [2:0] b,output [8:0] y,z);
    leaf descending[2:0](.a(d),.en(en),.y(y));
    leaf ascending[0:2](.a(b),.en(en),.y(z));
endmodule
"#;

const DEFPARAM: &str = r#"
`define TEST_WIDTH 16
module leaf #(parameter int WIDTH = 2, OFFSET = 1)(input [WIDTH-1:0] a,output [WIDTH-1:0] y);
    assign y = a + WIDTH'(OFFSET);
endmodule
module wrap(input [15:0] a,output [15:0] y);
    leaf u_sub(.a(a),.y(y));
endmodule
module top(input [15:0] a,output [15:0] y);
    wrap u(.a(a),.y(y));
    defparam u.u_sub.WIDTH = `TEST_WIDTH, u.u_sub.OFFSET = 33;
endmodule
"#;

const GENERATE: &str = r#"
module top(input [7:0] a,output [7:0] y);
    assign y[3:0] = gen_outer[1].gen_inner[0].sig ^ gen_outer[0].gen_inner[1].K;
    assign y[7:4] = gen_outer[0].gen_inner[0].sig;
    for (genvar i=0;i<2;i++) begin : gen_outer
      for (genvar j=0;j<2;j++) begin : gen_inner
        localparam logic [3:0] K=4'(i^j);
        wire [3:0] sig = a[4*(i^j)+:4] ^ K;
      end
    end
endmodule
"#;

const AGGREGATES: &str = r#"
module top(input [7:0] a,input b,input [1:0] ix,output [7:0] y,output flag);
    typedef struct {logic [7:0] d; logic v;} pkt_t;
    pkt_t p,q;
    logic [7:0] src[0:1][0:1], dst[2:3][0:1];
    assign p = '{a,b};
    assign q = p;
    assign src[0][0]=q.d;
    assign src[0][1]=a ^ 8'h10;
    assign src[1][0]=a ^ 8'h20;
    assign src[1][1]=a ^ 8'h30;
    assign dst = src;
    assign y = {q.d[3:0],dst[ix[1]+2][ix[0]][7:4]};
    assign flag = q.v;
endmodule
"#;

const STRUCT_MEMBERS: &str = r#"
module top(input [7:0] a,b, input s, output [7:0] y);
    typedef struct {logic [7:0] d[0:1]; logic v;} pkt_t;
    pkt_t p,q;
    logic [7:0] t[0:1];
    assign t = '{a,b};
    assign p = '{t,s};
    assign q.d = p.d;
    assign q.v = p.v;
    assign y = q.d[q.v];
endmodule
"#;

const INOUT: &str = r#"
module tap(inout wire p, input a, output y);
    assign y=p^a;
endmodule
module top(inout wire pad, input a, output y);
    tap u(.p(pad),.a(a),.y(y));
endmodule
"#;

const CASES: &str = r#"
module top(input [1:0] sel,input [7:0] a,b,c,d, output logic [7:0] y);
    always @* begin
        (* full_case, parallel_case *) case (sel)
            2'b00:y=a;
            2'b01:y=b;
            2'b10:y=c;
            2'b11:y=d;
        endcase
    end
endmodule
"#;

const CPU: &str = r#"
module top(input [7:0] a,b,input [2:0] op,input [3:0] shift, output logic [15:0] y);
    typedef logic signed [8:0] sum_t;
    sum_t cmp;
    assign cmp = sum_t'($signed(a)) - sum_t'($signed(b));
    always_comb begin
        case (op)
            3'd0:y=16'(a+b);
            3'd1:y=16'(a-b);
            3'd2:y=16'(cmp);
            3'd3:y=16'($signed(a) >>> shift);
            3'd4:y=16'({a,b} << shift);
            3'd5:y={15'd0,cmp[8]};
            3'd6:y={8'd0, a^b};
            default:y={8'd0, b};
        endcase
    end
endmodule
"#;

const AXI: &str = r#"
module top(input [15:0] addr,base,input [3:0] len, input signed [4:0] delta,
           output [15:0] next_addr, output [7:0] lane, output [5:0] wrapped);
    typedef logic [5:0] narrow_t;
    typedef logic [15:0] addr_t;
    assign lane = 8'((addr - base) >> 2);
    assign next_addr = addr_t'(addr + (addr_t'(len) << 2) + addr_t'(delta));
    assign wrapped = narrow_t'((addr + 16'(delta)) ^ (16'(len) << 5));
endmodule
"#;

const CRYPTO: &str = r#"
module top(input [31:0] a,b,c,k,output [31:0] y,output [7:0] mix);
    function automatic [31:0] rotr(input [31:0] d,input int sh);
        return (d >> sh) | (d << (32-sh));
    endfunction
    logic [31:0] s,ch;
    assign s=rotr(a,2)^rotr(a,13)^rotr(a,22);
    assign ch=(a&b)^(~a&c);
    assign y=32'(s+ch+k);
    logic [7:0] ax;
    assign ax=8'(a[7:0]<<1) ^ (a[7] ? 8'h1b : 8'h00);
    assign mix=ax ^ 8'(b[15:8]) ^ 8'(c[23:16]);
endmodule
"#;

fn map(
    scratch: &Scratch,
    source: &Path,
    lib: &Path,
    target: &Path,
    extra: &[&str],
) -> std::process::Output {
    ok(scratch
        .cli()
        .args(["synth", "--top", "top", "--effort", "low", "--lib"])
        .arg(lib)
        .args(extra)
        .arg("--out")
        .arg(target)
        .arg(source))
}

fn aig(
    scratch: &Scratch,
    yosys: &Path,
    source: &Path,
    path: &Path,
    lib: Option<&Path>,
) -> (Vec<String>, Vec<String>) {
    let pre = lib.map_or(String::new(), |lib| {
        format!(
            "read_liberty -ignore_miss_func -ignore_miss_dir -ignore_miss_data_latch {}; ",
            quoted(lib)
        )
    });
    let ascii = path.with_extension("aag");
    let script = format!(
        "{pre}read_verilog -sv {}; hierarchy -check -top top; flatten; proc; opt; techmap; opt; deminout; setundef -zero; aigmap; write_aiger -ascii -symbols {}",
        quoted(source),
        quoted(&ascii)
    );
    ok(scratch.command(yosys).args(["-q", "-p", &script]));
    canonical_aiger(&ascii, path)
}

#[test]
fn native_sv2017_matches_live_sv2v_yosys_and_abc() {
    let (Some(sv2v), Some(yosys), Some(abc), Some(lib)) =
        (external("sv2v"), external("yosys"), external("abc"), pdk(0))
    else {
        return;
    };
    let scratch = Scratch::new("sv2017");
    let fixtures = [
        ("interface", INTERFACE),
        ("interface_arrays", INTERFACE_ARRAYS),
        ("instance_arrays", ARRAYS),
        ("defparam", DEFPARAM),
        ("generate", GENERATE),
        ("aggregates", AGGREGATES),
        ("unpacked_struct_members", STRUCT_MEMBERS),
        ("inout", INOUT),
        ("case_attributes", CASES),
        ("cpu", CPU),
        ("axi", AXI),
        ("crypto", CRYPTO),
    ];
    for (name, rtl) in fixtures {
        let source = scratch.write(&format!("{name}.sv"), rtl);
        let mapped = scratch.path(&format!("{name}-native.v"));
        map(
            &scratch,
            &source,
            &lib,
            &mapped,
            if name == "case_attributes" {
                &["--honor-case-pragmas"]
            } else {
                &[]
            },
        );
        if name == "inout" {
            assert!(
                std::fs::read_to_string(&mapped)
                    .unwrap()
                    .contains("inout wire pad")
            );
        }
        let converted = ok(scratch.command(&sv2v).arg(&source));
        let reference = scratch.write(&format!("{name}-sv2v.v"), converted.stdout);
        let native_aig = scratch.path(&format!("{name}-native.aig"));
        let oracle_aig = scratch.path(&format!("{name}-oracle.aig"));
        let native_ports = aig(&scratch, &yosys, &mapped, &native_aig, Some(&lib));
        let oracle_ports = aig(&scratch, &yosys, &reference, &oracle_aig, None);
        assert_eq!(native_ports, oracle_ports, "{name}");
        eprintln!("SV-2017 ABC comparison: {name}");
        abc_cec(&scratch, &abc, &native_aig, &oracle_aig);
    }
    eprintln!(
        "SV-2017: {}/{} live sv2v/Yosys + ABC comparisons",
        fixtures.len(),
        fixtures.len()
    );
}

#[test]
fn case_pragmas_are_opt_in_and_pad_connection_is_preserved() {
    let scratch = Scratch::new("case-pad");
    let lib = scratch.write("fixture.lib", library(Variant::Full));
    let source = scratch.write(
        "case.sv",
        r#"module top(input [1:0] s,input a,b,output logic y);
        always @* (* full_case, parallel_case *) case(s)
            2'd0:y=a;
            2'd1:y=b;
        endcase
    endmodule"#,
    );
    let safe = map(&scratch, &source, &lib, &scratch.path("safe.v"), &[]);
    let relaxed = map(
        &scratch,
        &source,
        &lib,
        &scratch.path("relaxed.v"),
        &["--honor-case-pragmas"],
    );
    assert!(string(&safe.stdout).contains("1 latches"));
    assert!(string(&relaxed.stdout).contains("0 latches"));
    let pad = scratch.write(
        "pad.lib",
        r#"library(pad) { cell(PAD) { is_macro_cell : true; area : 8;
        pin(P) { direction : inout; } pin(OUT) { direction : output; }
    }}"#,
    );
    let boundary = scratch.write("boundary.sv", "module PAD(inout wire P,output wire OUT); endmodule\nmodule wrap(inout wire p,output y); PAD pad(.P(p),.OUT(y)); endmodule\nmodule top(inout wire ext,output y); wrap u(.p(ext),.y(y)); endmodule");
    let out = scratch.path("boundary.v");
    ok(scratch
        .cli()
        .args(["synth", "--top", "top", "--lib"])
        .arg(lib)
        .arg("--lib")
        .arg(pad)
        .arg("--out")
        .arg(&out)
        .arg(boundary));
    let netlist = std::fs::read_to_string(out).unwrap();
    assert!(
        netlist.contains("inout wire ext") && netlist.contains(".P(ext)"),
        "{netlist}"
    );
}
