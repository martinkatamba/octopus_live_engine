# OCTOPUS Live Engine (Rust)

Runs OCTOPUS YAML workflow blueprints inside your process: no Temporal server, worker or queue. It suits request-reply APIs that answer from memory, such as fraud scoring, tax and pricing, or login flows.

- Steps with conditions, loops, jumps, retries, timeouts and saga compensation.
- Declarative middlewares: API key, HS256 JWT, required roles, IP allow-list, rate limit, payload validation, caching and audit.
- An HTTP server with an interactive visualizer at `/visualizer`, and live events per job at `/stream/<job_id>`.
- Jobs in memory, or in Redis, Postgres, MySQL, SQL Server or SQLite.

The engine itself is [`octopus-live-core`](https://crates.io/crates/octopus-live-core), the same core the Python SDK runs on; this crate adds the HTTP routes, middlewares and visualizer around it.

## Use

```rust
use octopus_live_engine::{OctopusLiveEngine, ValueMap, vmap};

let mut engine = OctopusLiveEngine::new("");
engine.load_blueprints_from_directory("./config").unwrap();

engine.register_activity("CalculateTax", |input: &ValueMap| -> Result<ValueMap, String> {
    let amount = input.get("amount").and_then(|v| v.as_f64()).unwrap_or(0.0);
    Ok(vmap! {
        "tax" => amount * 0.15,
        "total" => amount * 1.15,
    })
});

// Run a workflow in the request...
let state = engine.execute_sync("order_tax_pipeline", vmap! { "amount" => 200.0 }).unwrap();

// ...or serve every workflow over HTTP, with the visualizer.
engine.start_server(8001).unwrap();
```

Every workflow is then served under `/api/v1.0.0/<workflow>`: `POST /execute` runs it in the request, and `POST /initiate` returns a job ID and runs it in the background.

For a complete service, with a branch, an error mapped to a 400 and the
visualizer, start from the hello-world example:
[examples/rust/hello_world](https://github.com/martinkatamba/octopus_live_engine/tree/main/examples/rust/hello_world).

![A job's path through the hello_world route, in the visualizer](https://raw.githubusercontent.com/martinkatamba/octopus_live_engine/main/examples/rust/hello_world/screenshots/02_vip_job.png)

## Upgrading to 2.0.0

2.0.0 runs on `octopus-live-core` 0.4.0, whose types this crate re-exports.

- **`IWorkflowEngine` has a new required method**, `initiate_async_from(workflow, route, method, payload)`.
  `initiate_async` now calls it with no route. Code that implements the trait itself (to pass its own
  engine to `register_live_routes`, say) must add it; code that only uses `OctopusLiveEngine` changes
  nothing.
- **`POST /initiate` applies what auth middleware injects** (security fix), as `/execute` always did.
  Up to 1.2.0 it skipped that step: a client could send `_injected_*` fields that reached the
  activities, and a `user_id` it sent wasn't replaced by the authenticated one.
- **A job started by `POST /initiate` records its route, method and client**, as a declared route's
  job does (decision D26). Up to 1.2.0 they were empty, and the client was `127.0.0.1`.
- **A background step (`async: true`) without `input` gets a masked field deeper in the data as the
  mask value** (decision D25), as the stored job shows it. Up to 1.2.0 only top-level masked fields
  were left out. A step that needs the real value lists it in `input`.

## Features

| Feature | Default | Adds |
|---|:---:|---|
| `redis`, `postgres`, `mysql`, `sqlite`, `mssql` | ✅ | The state stores |
| `temporal` | | Async steps on Temporal (`persistence.temporal`); building it needs `protoc` |

`--no-default-features` builds a memory-only engine with no dependencies.

## Require a role

`RoleAuthorizationMiddleware` lets a request through only if the caller has one
of `required_roles`. The roles come from the claims of a verified bearer token
(`roles`, or else `role`), so put `BearerAuthAndClaimsMiddleware` before it:

```yaml
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    config:
      jwt_secret: "<your HS256 secret>"
  - name: RoleAuthorization
    config:
      required_roles: ["auditor"]
```

Roles match exactly. A request with no claims is checked against its
`X-User-Roles` header (or `roles_header`) instead. The caller can set that
header, so rely on it only behind a gateway that sets it. This replaces
`allowed_initiator_roles`, which the engine refuses.

The blueprint format, middlewares and visualizer are documented in the [OCTOPUS Live Engine repository](https://github.com/martinkatamba/octopus_live_engine).

## Licence

MIT; see `LICENSE`.
