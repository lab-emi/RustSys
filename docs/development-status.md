# Development status

On the historical PicoRV32 run the strict equivalence check returned `LEC004`. A completed physical run cannot override that result. Treat bounded and inconclusive proofs separately from proven equivalence.

See the [historical comparison and its limitations](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/).

## Integrated capabilities

| Area | Available in the integration |
| --- | --- |
| Inputs | Native SystemVerilog-2017, Verilog, BLIF, AIGER, and mapped gate-level netlists (`--infer-sram`, opaque SRAM macros) |
| Synthesis | Bounded AIG optimization, cut-based technology mapping, explicit diagnostics, and deterministic 1T–12T output |
| Agent workflow | Recorded commands, hashes, reports and events; revision-guarded workspace synthesis, lint, and LEC |
| Shared foundation | `RustEDA-Common` owns the shared IR, parsers, workspace tables, unified `--device auto` / `--threads 0` CLI, and compute interfaces |
| Equivalence | Built-in SAT, FRAIG sweeping and induction `rustsys lec` and independent external `Yosys CEC`; budget exhaustion is never treated as a proof |

See [Equivalence scope](guide/checking.md) and [CPU performance and scaling](guide/performance.md).
