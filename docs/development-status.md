# Development status

Updated **2026-12-07**. All published RustSys benchmark numbers are measured strictly on **Apple M6** (`12` logical cores, `32 GiB` UMA, `macOS 27.2.1 arm64`, pinned LLVM `rustc 1.100.0`). Earlier 4-vCPU Linux Xeon / Ibex / PULPissimo host campaign snapshots have been retired so all published results reflect a single fair same-host comparison. Use the superproject’s exact gitlinks and lockfile when reproducing a run.

## Same-Host Apple M6 Status · 2026-12-07

- **Multi-design RTL synthesis (`100% CPU / 0% GPU`)**: `RustSys` synthesizes all four benchmark chips (`ihp_sha256_core`, `ihp_picorv32_top`, `ihp_aes_core`, `sky130_sha256_core`) directly from SV-2017/Verilog with zero `sv2v` and zero Python in **`0.47–0.98 s`** vs **`0.61–3.90 s`** for native `arm64` `Yosys 0.71 + ABC` (**`1.03×–4.00×` faster** in-flow; up to **`13.9×–17.3×`** on standalone ABC tech-mapping kernels), with **100% `rustsys lec` and independent `Yosys CEC` equivalence PASS** on all four designs.
- **Native SystemVerilog-2017 & automatic `--infer-sram`**: Supports SV-2017 `package`, `enum`, `typedef struct packed`, `logic`, `always_ff`/`always_comb`, `unique case`, named `generate` scopes (`SYNTH-REQ-0123`), `inout` supply handling (`SYNTH-REQ-0126`), `rustsys lint` (catching 50/50 hostile lint mutants), and automatic behavioral SRAM inference coupled to `RustSRAM` (`24.6×–81.1×` stdcell reduction).
- **SAT + IC3 `rustsys lec`**: Proves both combinational and sequential equivalence natively (catching 22/22 hostile bugs with exact counterexample traces), verified against external Yosys CEC with zero false passes.
- **Explicit GPU disclosure**: Standard E2E synthesis, `lint`, and `lec` execute **100% on CPU (`0% GPU`)** under both `--device auto` and `--device cpu`. Priority-cut mapping (`K = 32`) includes an opt-in Apple M6 Metal GPU path (`1.64×` vs 1T CPU, bit-identical netlist).

| Metric (Apple M6, 12T, Same-Host) | Compute / GPU | RustSys | Reference (`Yosys 0.71 + ABC`) | Delta / Verdict |
| --- | --- | ---: | ---: | --- |
| **`ihp_aes_core`** synth (`sg13g2_stdcell`) | **CPU (0% GPU)** | **0.98 s** | `3.90 s` | **4.00× faster**, CEC PASS |
| **`ihp_picorv32_top`** synth (`sg13g2_stdcell`) | **CPU (0% GPU)** | **0.47 s** | `1.83 s` | **3.88× faster**, CEC PASS |
| **`ihp_sha256_core`** synth (`sg13g2_stdcell`) | **CPU (0% GPU)** | **0.47 s** | `0.61 s` | **1.29× faster**, CEC PASS |
| **`sky130_sha256_core`** synth (`sky130_fd_sc_hd`) | **CPU (0% GPU)** | **0.60 s** | `0.62 s` | **1.03× faster**, CEC PASS |
| **Priority-cut mapping (`K = 32`, opt-in)** | **Apple M6 Metal GPU** | Bit-identical netlist | 1T CPU baseline | **1.64× vs 1T CPU** |

[Apple M6 Multi-Design Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/) · [RustSys Benchmark Guide](guide/benchmarks.md) · [RustEDA Engine Status](https://lab-emi.github.io/RustEDA/engine-status/)

## Integrated capabilities

| Area | Available in the integration |
| --- | --- |
| Inputs | Native SystemVerilog-2017, Verilog, BLIF, AIGER, and mapped gate-level netlists (`--infer-sram`, opaque SRAM macros) |
| Synthesis | Bounded AIG optimization, cut-based technology mapping, explicit diagnostics, and deterministic 1T–12T output |
| Agent workflow | Recorded commands, hashes, reports and events; revision-guarded workspace synthesis, lint, and LEC |
| Shared foundation | `RustEDA-Common` owns the shared IR, parsers, workspace tables, unified `--device auto` / `--threads 0` CLI, and compute interfaces |
| Equivalence | Built-in SAT + IC3 `rustsys lec` and independent external `Yosys CEC`; budget exhaustion is never treated as a proof |

See [Equivalence scope](guide/checking.md) and [CPU performance and scaling](guide/performance.md).
