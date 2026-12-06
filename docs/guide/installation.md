# Install RustSys

RustSys 0.1.0 is unreleased and is not published on crates.io. Install from this repository with Rust **1.100.0** and Cargo. The CPU workflow needs no external synthesis program, Python runtime or GPU toolkit.

## Build from source

Use RustEDA's pinned recursive checkout, or clone the repository directly:

```sh
git clone https://github.com/lab-emi/RustSys.git
cd RustSys
```

From the repository root:

```sh
cargo install --locked --path crates/apps/rustsys-cli
rustsys --version
rustsys synth --help
```

`rustsys` defaults to `--device auto` (honoring `$RUSTEDA_DEVICE`) and always falls back safely to pure-Rust CPU execution when neither Metal nor CUDA is compiled or available. For a strictly CPU-only build without GPU features:

```sh
cargo install --locked --path crates/apps/rustsys-cli --no-default-features
```

Install the companion workspace command if you want immutable revisions, library caching and JSON envelopes:

```sh
cargo install --locked --path crates/apps/rusteda-cli
rusteda --version
```

Cargo installs the binaries into its configured `bin` directory. Ensure that directory is on `PATH`. For development without installation, build with `cargo build --release -p rustsys-cli -p rusteda-cli` and use `target/release/rustsys` and `target/release/rusteda`.

## What you need for a real design

Supply your synthesizable RTL, its include paths and parameters, a top module, and at least one Liberty library. RustSys emits a flat structural Verilog netlist that instantiates cells from that library. It does not supply a production PDK with the executable.

The [quickstart](quickstart.md) uses a small synthetic library included in the repository. That library is useful for learning and regression tests; use the intended technology library for implementation work.

## Platforms and resources

Linux (`x86_64`/`aarch64`) and macOS Apple Silicon (`arm64`) are supported. Native CUDA and Apple Silicon Metal priority-cut mapping backends are both available; `--device auto` automatically selects CPU when a GPU is absent or not profitable for the design. See [GPU and timing workflows](gpu-and-timing.md) before selecting an explicit GPU backend.

Start with `--threads 1` when measuring or integrating a new design. The default is one worker per available CPU. Large designs also need explicit process memory and wall-clock limits; see [resource guidance](troubleshooting.md#resource-limits).

Continue with [your first netlist](quickstart.md), or use the [agent workflow](agents.md) to build a revision-aware integration.
