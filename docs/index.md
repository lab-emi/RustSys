---
title: RustSys — Pure-Rust SystemVerilog-2017 Synthesis, Lint & Formal LEC
description: Clean-room pure-Rust RTL synthesis (1.08x-6.61x faster same-host Apple M6 vs Yosys 0.71+ABC, 0% GPU), zero-sv2v SystemVerilog-2017, native lint, --infer-sram, and SAT/IC3 formal equivalence checking.
---

# RustSys

Clean-room, pure-Rust **SystemVerilog-2017 synthesis**, **RTL linting (`rustsys lint`)**, **macro-aware timing optimization (`--goal delay`)**, **automatic SRAM inference (`--infer-sram`)**, and **SAT/IC3 formal equivalence checking (`rustsys lec`)** — replacing `sv2v`, `Verilator --lint-only`, `Yosys + ABC`, and external LEC scripts across **IHP SG13G2**, **SKY130A**, and **GF180MCU D**.

[All RustEDA modules](https://lab-emi.github.io/RustEDA/) · [Apple M6 Benchmarks](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/) · [Phase 10 Campaign](https://lab-emi.github.io/RustEDA/benchmarks/phase10-pure-rust-campaign/) · [Development status](development-status.md)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="assets/rustsys-banner.svg">
  <img src="assets/rustsys-banner.gif" alt="RustSys pipeline: Verilog RTL to AIG optimization, standard-cell mapping, and formal equivalence checking" width="1200">
</picture>

## Same-Host Apple M6 Highlights (2026-12-22)

| Benchmark / Gate (Apple M6) | RustSys | Reference (`Yosys 0.71+ABC` / `Verilator`) | Delta | Compute / GPU |
| --- | ---: | ---: | --- | :---: |
| **`ihp_aes_core` synthesis** (`sg13g2_stdcell`) | **0.60 s** | `3.99 s` | **6.61× faster**, native `lec` PROVEN | **CPU (0% GPU)** |
| **`ihp_picorv32_top` synthesis** (`sg13g2_stdcell`) | **0.48 s** | `1.79 s` | **3.74× faster**, post-PnR CEC PASS | **CPU (0% GPU)** |
| **`ihp_sha256_core` / `sky130_sha256_core`** | **0.48 s** / **0.58 s** | `0.64 s` / `0.63 s` | **1.34× / 1.08× faster**, native `lec` PROVEN | **CPU (0% GPU)** |
| **Macro-aware `--goal delay` + `opt-timing`** (IHP 8.5 ns) | **WNS `+0.89 ns` (`131.5 MHz`)** | Baseline `-1.11 ns` | **0 DRVs, ABC `&cec` proven** | **CPU (0% GPU)** |
| **SV-2017 zero-`sv2v` / `rustsys lint` / `rustsys lec`** | **12/12 SV · 33/33 lint · 24/24 LEC** | `sv2v` / `Verilator` / `ABC 1.01` | **44/44 LEC mutants caught** | **CPU (0% GPU)** |
| **Auto SRAM inference (`--infer-sram`)** | **10 / 10 PDK cases** | `iverilog` (`0/3,200` mismatches) | **10×–1,822× fewer stdcells** | **CPU (0% GPU)** |
| **Priority-cut mapping (`K = 32`, opt-in Metal)** | **Bit-identical netlist** | `1T` CPU baseline | **`auto` keeps E2E on CPU** (`gpu_used=false`) | **Opt-in Metal GPU** |

## Guides & Reference

- **Get started**: [Installation](guide/installation.md) · [Quickstart](guide/quickstart.md) · [Synthesis](guide/synthesis.md) · [AI Agents](guide/agents.md)
- **Verification**: [Equivalence checking](guide/checking.md) · [Dual-PDK testing](verification/pdk.md) · [Requirements](verification/requirements.md)
- **Reference**: [CLI](reference/cli.md) · [Language support](reference/language-support.md) · [Reports](reference/reports.md) · [Architecture](architecture/index.md)

## Known Limits

- Exhausted SAT/IC3 equivalence budgets always report coded `LEC003` (`unverified`), never a pass.
- Non-synthesizable simulation constructs emit explicit diagnostics instead of silent drops.
