# octopus-live-core

The engine every OCTOPUS Live Engine SDK shares: YAML workflow blueprints, the step pipeline (conditions, loops, jumps, retries, timeouts, saga compensation), middlewares, state stores, async dispatch, and the visualizer's diagram compiler. HTTP routing and the activity code stay in the host language.

To run workflows from Rust, use [`octopus_live_engine`](https://crates.io/crates/octopus_live_engine), which puts HTTP routes, middlewares and the visualizer around this crate. The Python, .NET, Java and Go SDKs load it through the C ABI in [`octopus-live-ffi`](https://crates.io/crates/octopus-live-ffi).

## Features

The defaults give real Redis, Postgres, MySQL, SQLite and SQL Server stores. `default-features = false` builds the memory-only core, whose only dependency is `regex`.

| Feature | Adds |
|---|---|
| `redis`, `postgres`, `mysql`, `sqlite`, `mssql` | that state store (on by default) |
| `duckdb` | a DuckDB store; builds DuckDB's C++, which takes minutes |
| `temporal` | durable workflows on Temporal; building it needs `protoc` |

The library is `octopus_core`: `use octopus_core::...`.

`CONTRACT_VERSION` is the version of what the SDKs depend on: the C functions, the JSON that crosses them, and the visualizer's graph. An SDK refuses to load a core with a different value.

Source and the SDKs: <https://github.com/martinkatamba/octopus_live_engine>. MIT licence.
