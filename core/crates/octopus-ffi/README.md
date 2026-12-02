# octopus-live-ffi

A C ABI over [`octopus-live-core`](https://crates.io/crates/octopus-live-core), the OCTOPUS Live Engine's shared engine. The .NET, Java and Go SDKs load it as a native library; its header is `include/octopus.h`.

- Every value crosses the boundary as UTF-8 JSON. Text arguments are NUL-terminated.
- Results come back in an `OctopusBuf`, which the caller frees with `octopus_buf_free`.
- A function that can fail returns `OCTOPUS_OK` or an `OCTOPUS_ERR_*` code. `octopus_last_error` then describes the failure, on the same thread, as JSON `{code, type, message}`.
- No panic crosses the boundary: each export catches it and returns `OCTOPUS_ERR_PANIC`.
- `octopus_contract_version()` returns the contract version; an SDK refuses a library with a different one.

The crate builds a `cdylib`, a `staticlib` and an `rlib`. Features: `temporal` (needs `protoc`) and `duckdb`.

To run workflows from Rust, use [`octopus_live_engine`](https://crates.io/crates/octopus_live_engine) instead.

Source and the SDKs: <https://github.com/martinkatamba/octopus_live_engine>. MIT licence.
