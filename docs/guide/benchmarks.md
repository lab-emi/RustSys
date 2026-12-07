# Understand the benchmarks

All published RustSys benchmarks are measured **strictly on a single Apple M6 host** (`12` logical cores, `32 GiB` UMA, `macOS 27.2.1 arm64`, pinned LLVM `rustc 1.100.0`) against native Apple Silicon `arm64` **Yosys 0.71 + ABC** under the exact same standard-cell libraries, clock constraints, and thread budget (`12` threads). Earlier 4-vCPU Linux Xeon / Ibex / PULPissimo benchmark snapshots have been retired in favor of same-host Apple M6 receipts ([RustEDA Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/) · [Apple M6 Multi-Design Receipt](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/)).

**GPU disclosure**: All end-to-end RTL synthesis, `lint`, and SAT/IC3 `lec` stages run **100% on CPU (`0% GPU`)** under both `--device auto` and `--device cpu`. Priority-cut mapping (`K = 32`) also provides an opt-in Apple M6 Metal GPU path (`1.64×` vs 1T CPU, bit-identical netlist).

## Same-Host Apple M6 Multi-Design Synthesis (12T, 0% GPU)

Head-to-head synthesis timings extracted from the 4-design same-host RTL-to-GDS benchmark (`RustSys` vs native `Yosys 0.71 + ABC`, zero `sv2v`, zero Python wrappers, identical PDK Liberty libraries):

| Design (PDK / Library) | Compute / GPU | RustSys Wall | Native `Yosys 0.71 + ABC` Wall | Speedup | Post-Route Equivalence (`lec` / `Yosys CEC`) |
| --- | --- | ---: | ---: | ---: | :---: |
| **`ihp_aes_core`** (`ihp-sg13g2` / `sg13g2_stdcell`) | **CPU (0% GPU)** | **0.98 s** | `3.90 s` | **4.00×** | **PROVEN** (`0` mismatches) |
| **`ihp_picorv32_top`** (`ihp-sg13g2` / `sg13g2_stdcell`) | **CPU (0% GPU)** | **0.47 s** | `1.83 s` | **3.88×** | **PROVEN** (`0` mismatches) |
| **`ihp_sha256_core`** (`ihp-sg13g2` / `sg13g2_stdcell`) | **CPU (0% GPU)** | **0.47 s** | `0.61 s` | **1.29×** | **PROVEN** (`0` mismatches) |
| **`sky130_sha256_core`** (`sky130A` / `sky130_fd_sc_hd`) | **CPU (0% GPU)** | **0.60 s** | `0.62 s` | **1.03×** | **PROVEN** (`0` mismatches) |

- **Standalone ABC tech-map kernels**: On standalone technology-mapping workloads (`sha256_core`, `aes_core`), `RustSys` runs **13.9×–17.3× faster** than Yosys+ABC on the same Apple M6 host (`100% CPU / 0% GPU`).
- **Honest QoR trade-off**: In full same-library RTL-to-GDS runs on Apple M6, `RustSys` + `RustROAD` delivers **`+8.8%` to `+39.0%` higher Fmax** (`OpenSTA 3.2.0` TT/SS) and **`0/0/0` DRVs** (vs `1,807` and `3,040` slew/cap DRVs on `picorv32` and `sky130_sha256` in native OpenROAD), while Yosys+ABC+OpenROAD currently produces **`4.1%–13.9%` smaller non-filler cell area**.

## Synthesis inside the flow

RustSys runs as an ordinary workspace step of the native zero-Python `rusteda flow run` executor. `rustsys synth` elaborates SystemVerilog-2017 directly (zero `sv2v`), maps the design to the target PDK Liberty library (with optional `--infer-sram` macro inference), and writes the mapped gate-level netlist consumed by `RustROAD` placement, CTS, resizing, routing, and signoff. The [agent workflow](agents.md) describes the same commands.

## Equivalence

The flow's synthesis equivalence gate (`rustsys lec`) proves the synthesized netlist equivalent to the original RTL, and the final equivalence gate proves the post-route netlist equivalent to the original RTL (independently corroborated by `Yosys CEC`). Each gate binds the hashes of the RTL and of the netlist it checks, and a gate that is not proven fails the run. A successful synthesis exit status is not evidence of equivalence.

The proof uses two-valued RTL event semantics: ordinary X/Z data is completed to zero, original and implementation initial states stay arbitrary, and no reset or input assumption is added. The [checking guide](checking.md) explains this semantic model.

## Measurement & reproduction

See [CPU performance and scaling](performance.md) for the harness methodology and [Apple M6 Same-Host Multi-Design Receipt](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/) for exact commands, tool versions, and SHA-256 receipts.
