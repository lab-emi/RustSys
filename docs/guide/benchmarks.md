# Understand the benchmarks

All published RustSys benchmarks are measured **strictly on a single Apple M6 host** (`12` logical cores, `32 GiB` UMA, `macOS 27.3 arm64`, pinned LLVM `rustc 1.100.0`) against native Apple Silicon `arm64` **Yosys 0.71 + ABC** under SHA-256-identical standard-cell libraries, identical SDC constraints, and identical thread budget (`12` threads) via [`scripts/bench_m6_same_host.py`](https://github.com/lab-emi/RustEDA/blob/main/scripts/bench_m6_same_host.py) ([RustEDA Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/) · [Apple M6 Multi-Design Receipt](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/)).

**GPU disclosure**: All end-to-end RTL synthesis, `lint`, and SAT/IC3 `lec` stages run **100% on CPU (`0% GPU`, empirically verified per step)** under both `--device auto` and `--device cpu`. Priority-cut mapping (`K = 32` replication lanes) also provides an opt-in Apple M6 Metal GPU path producing bit-identical netlists.

## Same-Host Apple M6 Multi-Design Synthesis (12T, 0% GPU, 2026-12-22)

Head-to-head synthesis timings extracted from the 4-design same-host RTL-to-GDS benchmark (`RustSys` vs native `Yosys 0.71 + ABC`, zero `sv2v`, zero Python wrappers, SHA-256-identical PDK Liberty libraries):

| Design (PDK / Library) | Compute / GPU | RustSys Wall | Native `Yosys 0.71 + ABC` Wall | Speedup | Post-Route Equivalence (`lec` / `Yosys CEC`) |
| --- | --- | ---: | ---: | ---: | :---: |
| **`ihp_aes_core`** (`ihp-sg13g2` / `sg13g2_stdcell`) | **CPU (0% GPU)** | **0.60 s** | `3.99 s` | **6.61×** | **PROVEN** (`0` mismatches) |
| **`ihp_picorv32_top`** (`ihp-sg13g2` / `sg13g2_stdcell`) | **CPU (0% GPU)** | **0.48 s** | `1.79 s` | **3.74×** | **Yosys CEC PASS** *(strict `LEC004` on uninit `cpuregs`)* |
| **`ihp_sha256_core`** (`ihp-sg13g2` / `sg13g2_stdcell`) | **CPU (0% GPU)** | **0.48 s** | `0.64 s` | **1.34×** | **PROVEN** (`0` mismatches) |
| **`sky130_sha256_core`** (`sky130A` / `sky130_fd_sc_hd`) | **CPU (0% GPU)** | **0.58 s** | `0.63 s` | **1.08×** | **PROVEN** (`0` mismatches) |

- **Honest QoR trade-off**: In full same-library RTL-to-GDS runs on Apple M6, `RustSys` + `RustROAD` delivers **`+15.3%` to `+60.8%` higher matched-corner SS Fmax** (`OpenSTA 3.2.0`) and **`0/0/0` DRVs** across all 4 designs (vs `14–2,945` slew / `18–243` cap DRVs in native OpenROAD), while Yosys+ABC+OpenROAD currently produces **`3.7%–13.9%` smaller non-filler cell area**.

## Synthesis inside the flow

RustSys runs as an ordinary workspace step of the native zero-Python `rusteda flow run` executor. `rustsys synth` elaborates SystemVerilog-2017 directly (zero `sv2v`), maps the design to the target PDK Liberty library (with optional `--infer-sram` macro inference), and writes the mapped gate-level netlist consumed by `RustROAD` placement, CTS, resizing, routing, and signoff. The [agent workflow](agents.md) describes the same commands.

## Equivalence

The flow's synthesis equivalence gate (`rustsys lec`) proves the synthesized netlist equivalent to the original RTL, and the final equivalence gate proves the post-route netlist equivalent to the original RTL (independently corroborated by `Yosys CEC`). Each gate binds the hashes of the RTL and of the netlist it checks, and a gate that is not proven fails the run. A successful synthesis exit status is not evidence of equivalence.

The proof uses two-valued RTL event semantics: ordinary X/Z data is completed to zero, original and implementation initial states stay arbitrary, and no reset or input assumption is added. The [checking guide](checking.md) explains this semantic model.

## Measurement & reproduction

See [CPU performance and scaling](performance.md) for the harness methodology and [Apple M6 Same-Host Multi-Design Receipt](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/) for exact commands, tool versions, and SHA-256 receipts.
