# Checking synthesis results

Compare runtime and cell area on the same input RTL, library, constraints and
top module. Report the workload, proof assumptions, hardware and thread count.

## Synthesis inside the flow

The [December runs](https://lab-emi.github.io/RustEDA/benchmarks/multi-design/)
exercised synthesis in a larger design flow. A completed synthesis step
does not guarantee a completed equivalence check. The PicoRV32 run had a
strict `LEC004` result.

## Equivalence

Native logic equivalence uses SAT, FRAIG sweeping and induction. ABC supplies
PDR in separate reference runs. Record the reset semantics, bounded depth,
assumptions, resource limits and any unresolved proof obligations.

## Measurement and reproduction

See [CPU performance and scaling](performance.md) and the
[reference cases](https://github.com/lab-emi/RustSys/blob/06a530bad8ed4f2d4db91ddf5143a80c04e4fe41/verification/benchmarks/open-hardware/README.md).
