# Blueprint reference

Every key a blueprint YAML file can use: where it goes, what it does, and an
example. The [directory](#directory) lists them all, A to Z.

The behaviour described is the engine core's, which the Rust, .NET and Python
SDKs run on. Go and Java have engines of their own; [Go and Java](#go-and-java)
lists where they differ. The rules the SDKs are tested against are in
[core/conformance/decisions.md](../core/conformance/decisions.md) (D1, D2, …).

Keys are case-sensitive and written in `snake_case`. A key the engine doesn't
know is ignored without a warning, so check the spelling. Several keys have
**aliases**, other spellings with the same meaning. They're listed for reading
older blueprints; write the main name.

## Contents

- [A blueprint at a glance](#a-blueprint-at-a-glance)
- [Directory](#directory)
- [Top level](#top-level)
- [Routes (`api:`)](#routes-api)
  - [Files](#files)
  - [Job IDs and repeats](#job-ids-and-repeats)
- [Steps](#steps)
  - [What a step does, in order](#what-a-step-does-in-order)
  - [Activities and data](#activities-and-data)
  - [Branches](#branches)
  - [Loops](#loops)
  - [Timeouts, delays and retries](#timeouts-delays-and-retries)
  - [Background steps and signals](#background-steps-and-signals)
  - [Waiting for a signal](#waiting-for-a-signal)
  - [Sagas: compensation and pivot](#sagas-compensation-and-pivot)
  - [Ending early and jumping](#ending-early-and-jumping)
- [Conditions](#conditions)
- [Error mapping (`exceptions:`)](#error-mapping-exceptions)
- [Global error handler](#global-error-handler)
- [Middlewares](#middlewares)
  - [Built-in middlewares](#built-in-middlewares)
  - [Who called, and how](#who-called-and-how)
  - [Roles](#roles)
- [Masking](#masking)
- [Persistence](#persistence)
- [Refused keys](#refused-keys)
- [Go and Java](#go-and-java)

## A blueprint at a glance

```yaml
workflow_name: orders                 # the workflow's name; part of its built-in routes
version: "1.0.0"
description: "Takes orders and charges for them."
compensation_mode: sync

middlewares:                          # checks every request passes first
  - name: ApiKeyAuthMiddleware
    excludes: [/health]
    config:
      valid_keys: ["k-7f3a9c"]

masking:                              # hidden in traces, history and the visualizer
  fields: [card_number]

api:                                  # the HTTP routes the workflow serves
  - route: /api/v1/orders
    method: POST
    status_code: 201
    steps:
      - id: step_validate
        activity: ValidateOrder
        exceptions:                   # turn an error into an HTTP answer
          - exception: out of stock
            code: 409
            message: "That item is sold out."

      - id: step_charge
        activity: ChargeCard
        compensation: RefundCard      # undone if a later step fails
        retry_policy:
          max_attempts: 3

      - id: step_route_by_size       # a branch
        condition:
          field: total
          operator: greater_than
          value: 1000
          then_steps:
            - id: step_manual_review
              activity: FlagForReview

      - id: step_reply
        activity: BuildReceipt
        is_output: true               # this step's output is the response

      - id: step_email
        activity: SendReceiptEmail
        async: true                   # runs after the response is sent
```

The activities (`ValidateOrder`, `ChargeCard`, …) are functions you register
in code under those names. Each one gets the job's data so far and returns a
map, which is merged into the data for the steps after it.

## Directory

Every key, A to Z. *Where* is the level it belongs to: **top** (the file's
root), **route** (an `api:` entry), **step**, **condition**, **loop**,
**retry**, **exception** (an `exceptions:` entry), **middleware**, **handler**
(the global error handler), **masking** or **persistence**.

| Key | Where | What it does |
|---|---|---|
| [`activity`](#activities-and-data) | step | The registered function the step runs. An unregistered name fails the job. |
| [`activity`](#error-mapping-exceptions) | exception, handler, middleware | A function to run when the error happens, or after the response. |
| [`allowed_initiator_roles`](#refused-keys) | top | Refused by every SDK; use a middleware. |
| [`api`](#routes-api) | top | The HTTP routes the workflow serves. |
| [`async`](#background-steps-and-signals) | step, exception, handler, middleware | Run in the background, without holding up the response. Alias: `is_async`. |
| [`await_signal`](#waiting-for-a-signal) | step | Pause the job until a person's or a webhook's signal arrives. Alias: `human_step`. |
| [`backoff_coefficient`](#timeouts-delays-and-retries) | retry | How much the wait grows after each attempt. Default 2. |
| [`branching_step`](#branches) | step | A label marking the step as a branch. |
| [`code`](#error-mapping-exceptions) | exception, handler | The HTTP status to answer with. Alias: `status_code`. |
| [`collect`](#collecting-each-items-outcome) | loop | A data field that gets each item's outcome when the loop ends. |
| [`compensate`](#sagas-compensation-and-pivot) | step | Stop here and undo the completed steps. Aliases: `rollback`, `trigger_compensation`. |
| [`compensation`](#sagas-compensation-and-pivot) | step | The function that undoes this step if a later step fails. |
| [`compensation_mode`](#top-level) | top | `sync` (default) or `async`: run compensations inline, or in the background. |
| [`condition`](#conditions) | step | One test, or a `rule:` expression, that decides the branch. |
| [`conditions`](#conditions) | step | A group of tests joined by `match: all` or `any`. |
| [`config`](#middlewares) | middleware | The middleware's settings. |
| [`continue_on_error`](#loops) | loop | Keep looping when an item fails. |
| [`delay_seconds`](#timeouts-delays-and-retries) | step | Wait this long before the step runs. |
| [`description`](#top-level) | top, route, step | Text for people; shown in the visualizer and API docs. |
| [`dynamic_branching`](#refused-keys) | step | Refused by the core; use `condition`. |
| [`else`, `else_steps`](#branches) | step, condition | Steps that run when the condition is false. |
| [`enabled`](#masking) | masking | `false` turns this masking block off. |
| [`error_handling`](#global-error-handler) | top | Holds `global_handler`. |
| [`exception`](#error-mapping-exceptions) | exception | What the entry matches: an error type, or part of the message. Alias: `name`. |
| [`exceptions`](#error-mapping-exceptions) | step, middleware | Map errors to HTTP answers. |
| [`excludes`, `includes`](#middlewares) | middleware | Paths the middleware skips, or the only paths it checks. Aliases: `exclude`, `include`. |
| [`field`](#conditions) | condition | The data path to test. Alias: `variable`. |
| [`fields`](#masking) | masking | The fields to hide. Alias: `mask_fields`. |
| [`for_each`](#loops) | step | Same as `loop`. |
| [`global_exception_handler`](#global-error-handler) | top | Same as `error_handling.global_handler`. |
| [`global_handler`](#global-error-handler) | top (under `error_handling`) | What to answer, and run, for an error nothing else matched. |
| [`headers`](#error-mapping-exceptions) | exception, handler | Response headers to add to the error answer. |
| [`id`](#activities-and-data) | step | The step's name, unique in the workflow. |
| [`include_stack_trace`](#global-error-handler) | handler | Read, but the core doesn't act on it. |
| [`initial_interval_ms`](#timeouts-delays-and-retries) | retry | The wait before the second attempt. Default 200. |
| [`input`](#background-steps-and-signals) | step | The only fields a background step, or a paused job, keeps. |
| [`input_model`, `output_model`](#routes-api) | route | Names of models you register in code, for validation and API docs. |
| [`is_output`](#activities-and-data) | step | This step's output is the route's response. Alias: `output`. |
| [`item_variable`](#loops) | loop | The name each item gets in the data. Default `item`. |
| [`items`, `items_field`](#loops) | loop | The list to loop over, or the data field that holds it. |
| [`jump_to`](#ending-early-and-jumping) | step | Continue at the step with this `id`. |
| [`jump_to_step_index`](#ending-early-and-jumping) | step | Continue at this position in the step list. Alias: `rewind_to_step_index`. |
| [`loop`](#loops) | step | Run the step's activity once per item of a list. |
| [`mask_fields`](#masking) | top (under `telemetry`), step | A list of fields to hide. |
| [`mask_value`](#masking) | masking | What hidden values are replaced with. Default `********`. Alias: `mask`. |
| [`masking`](#masking) | top, step | Fields to hide everywhere the engine records or shows a job. |
| [`match`](#conditions) | conditions | `all` (default) or `any`. |
| [`max_attempts`](#timeouts-delays-and-retries) | retry | How many times to try the activity. Default 1. |
| [`max_iterations`](#loops) | loop | At most this many items. Default 100. |
| [`maximum_interval_ms`](#timeouts-delays-and-retries) | retry | The longest wait between attempts. |
| [`message`](#error-mapping-exceptions) | exception, handler | The error text the caller gets. Alias: `detail`. |
| [`metadata`](#top-level) | top | Free-form data for you; the engine keeps it but doesn't use it. |
| [`method`](#routes-api) | route | The HTTP method. |
| [`middlewares`](#middlewares) | top | Checks every request goes through before its steps. |
| [`mode`](#top-level) | top | `sync` or `hybrid`; a label the visualizer and `/health` show. |
| [`name`](#middlewares) | middleware | A built-in middleware, or one you register in code. |
| [`namespace`](#top-level) | top | A label for grouping workflows. |
| [`operator`](#conditions) | condition | How to compare: `equals`, `greater_than`, `in`, … |
| [`persistence`](#persistence) | top | Where jobs are stored, and the Temporal connection. |
| [`pivot`](#sagas-compensation-and-pivot) | step | Past this step, earlier steps are no longer undone. |
| [`reason`](#ending-early-and-jumping) | step | The message for `settle`, `terminate` or `compensate`. |
| [`redaction`](#masking) | top | Same as `masking`. |
| [`retry_policy`](#timeouts-delays-and-retries) | step | Try the activity again when it fails. |
| [`route`](#routes-api) | route | The path the route answers on. |
| [`rule`](#conditions) | condition | An expression such as `total > 100 and not vip`. |
| [`settle`](#ending-early-and-jumping) | step | End the job here, successfully. Alias: `terminate`. |
| [`status_code`](#routes-api) | route, step | The HTTP status of a successful answer; on a `settle` step, the answer when the job [settles there](#ending-early-and-jumping); on a `compensate` step, the answer when it [rolls back](#sagas-compensation-and-pivot) (D34). |
| [`steps`](#steps) | top, route | The steps to run, in order. |
| [`summary`, `tags`](#routes-api) | route | API docs (`/docs`) text and grouping. |
| [`telemetry`](#masking) | top | Holds `masking` and `mask_fields`. |
| [`then`, `then_steps`](#branches) | step, condition | Steps that run when the condition holds. |
| [`timeout_seconds`](#timeouts-delays-and-retries) | step | The longest one attempt may take; for `await_signal`, how long to wait. |
| [`type`](#middlewares) | middleware | `pre-request` (default) or `post-request`. |
| [`value`](#conditions) | condition | What the field is compared with. |
| [`version`](#top-level) | top | The workflow's version; part of its built-in routes. |
| [`workflow_name`](#top-level) | top | The workflow's name. Required. |

## Top level

```yaml
workflow_name: orders
version: "1.0.0"
namespace: shop
description: "Takes orders and charges for them."
mode: sync
compensation_mode: sync
metadata:
  owner: payments-team
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `workflow_name` | string | — | The workflow's name. Required. Calls, the visualizer (`?domain=`) and the built-in routes use it. |
| `version` | string | `1.0.0` | Part of the built-in routes: `/api/v<version>/<workflow_name>/execute` and the others. `1.0.0` and `v1.0.0` give the same routes. Quote it, so YAML doesn't read `1.0` as a number. |
| `namespace` | string | — | A label; the visualizer shows it. |
| `description` | string | — | Shown in the visualizer. |
| `mode` | string | — | `sync` or `hybrid`. A label that the visualizer and `/health` show. Temporal is turned on by [`persistence.temporal`](#persistence), not by this key; set both together (D13). |
| `compensation_mode` | string | `sync` | `sync`: compensations run inside the request, and their output is merged into the job's data (D4). `async`: they're handed to the background dispatcher (in memory, or Temporal in hybrid mode), and the request doesn't wait, so the state it returns doesn't have their output. On the core, each one's outcome and output are recorded in the stored job when it finishes (D4). |
| `metadata` | map | — | Anything you like. The engine keeps it with the blueprint but doesn't read it. |
| `api` | list | — | The workflow's HTTP routes. See [Routes](#routes-api). |
| `steps` | list | — | Steps for the built-in `/execute` and `/initiate` routes. A workflow with only `api:` routes can leave this out. See [Steps](#steps). |
| `middlewares` | list | — | See [Middlewares](#middlewares). |
| `auth` | string | `all` | How the auth middlewares that cover a path combine: `all` (each must pass) or `any` (one valid credential is enough, and the engine requires a caller). See [Who called, and how](#who-called-and-how). |
| `masking`, `telemetry`, `redaction` | map | — | See [Masking](#masking). |
| `error_handling`, `global_exception_handler` | map | — | See [Global error handler](#global-error-handler). |
| `persistence` | map | — | See [Persistence](#persistence). |

## Routes (`api:`)

Each entry is one HTTP route with its own steps.

```yaml
api:
  - route: /api/v1/orders/{order_id}
    method: GET
    status_code: 200
    summary: "Look up an order"
    description: "Returns the order and its shipping status."
    tags: ["Orders"]
    output_model: OrderView
    steps:
      - id: step_load
        activity: LoadOrder
        is_output: true
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `route` | string | — | The path. A path that doesn't start with `/api/` is put under the workflow's prefix: `orders/{id}` in workflow `shop` version `1.0.0` becomes `/api/v1.0.0/shop/orders/{id}`. |
| `method` | string | — | `GET`, `POST`, `PUT`, `PATCH` or `DELETE`. |
| `status_code` | number | 200 | The status of a successful answer, such as 201 or 204. Errors use their own codes; see [Error mapping](#error-mapping-exceptions). |
| `summary`, `description`, `tags` | text, text, list | — | What the API docs at `/docs` (and `/openapi.json`) show for the route. |
| `input_model`, `output_model` | string | — | The name of a model you register in code (`register_model` and its equivalents). The SDKs use them to check the request body and to describe the route in the API docs. Python refuses a route naming a model nobody registered when it builds the app (from 10.0.0; before, the route took any body), and so does .NET when it mounts the routes (from 12.0.0). A body that doesn't fit the `input_model` answers `422` before any job, `{"detail": [{type, loc, msg, input}]}` with a `loc` such as `["body", "items", 0, "qty"]` for each problem; .NET checks the model's DataAnnotations (`[Required]`, `[Range]`, `[MinLength]`, ...) and its nested models' too, from 12.0.0 (before, its routes took any body). A field the model can't be built without (a constructor parameter without a default, a `required` member) is required as in pydantic, on .NET from 13.0.0, so a body or an answer without it is `missing`; before, it was read as its default. The steps get the checked model, with its defaults and without the fields it doesn't declare (Python's `model_dump()`; .NET from 13.0.0, before which they got the body as sent), and the API docs list the `422` and the model's rules. Python and .NET also check the answer against `output_model`. An answer that doesn't fit fails the job (it's recorded `FAILED`, 500, `OutputModelError`), and the client gets a plain 500 with the job's `X-Job-ID`, never the data or the validation errors. |
| `files` | list | — | The files the route takes, as `multipart/form-data`. Python from `octopus-live-wire` 13.0.0 (D43); the core, Rust, .NET, Go and Java from their D45 releases. See [Files](#files). |
| `steps` | list | — | The steps the route runs. See [Steps](#steps). |

The response is the output of the step marked [`is_output`](#activities-and-data).
Every response carries the job's ID in the `X-Job-ID` header.

**`?raw=1`** (or `?raw=true`) answers with the job instead: its `data` and
each step's trace, masked as a stored job is, without the `output_model`
check. It's for debugging, so only a caller the tooling rule lets in gets it
(D47): the rule that guards the visualizer and job history, so by default a
caller on the engine's machine, or one with the engine API key when there
is one. Anyone else gets the route's normal answer, as if they hadn't asked.
Up to Python 15.0.0, Rust 11.0.0, .NET 12.0.0, Java 11.0.0 and `go/v1.12.0`
any caller got the raw answer, so the job's internals (stock, reservations,
ids) reached anyone who added `?raw=1`.

**The body** of a `POST`, `PUT` or `PATCH` route is a JSON object; its fields
join the job's data, under the query's and the path's values. An empty body
or `null` is no fields. A body that isn't a JSON object answers `400`
`MalformedJsonException` ("Malformed JSON syntax in request body.") before
any job starts, unless its `Content-Type` names something other than JSON:
then the body is left to the middlewares. Go and Rust always did this;
.NET and Python (on a route without `input_model`) took such a body as no
fields up to .NET 11.0.0 and Python 14.1.0, and ran the job.

**In the API docs**, a route that can pause for a signal (D24) lists `202`
with the paused body, and the workflow's job routes (`result`, `signal`,
`webhook`) are listed under its prefix, on .NET from 12.0.0.

### Files

A `POST`, `PUT` or `PATCH` route with `files` takes `multipart/form-data`
instead of JSON (decision D43). Its text fields join the job's data as a
JSON body's fields would, and an `input_model` checks them (422 when they
don't fit, before any job, and the files it took go); the steps get the
checked model. A form sends only text, so a field the model reads as a
number or a bool is taken from its text: `"3"` is 3, `"true"`, `"on"` or
`"1"` is true. .NET did this from its release after 13.0.0; up to 13.0.0
the fields went into the data unchecked. Each file is kept aside, and the
data gets a descriptor for it, never its bytes:

```yaml
api:
  - route: /api/v1/avatars
    method: POST
    files:
      - name: avatar          # the form field it arrives in
        max_size: 5MB
        types: [image/png, image/jpeg]
      - name: extras
        types: ["image/*"]
        required: false
        multiple: true
        max_count: 4
      - receipt               # just a name: any type, up to 10 MB
    steps:
      - id: step_save
        activity: SaveAvatar
```

```json
{"avatar": {"id": "9f0c…", "filename": "cat.png", "content_type": "image/png",
            "size": 48213, "sha256": "e3b0…"}}
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `name` | string | — | The form field the file arrives in, and its key in the data. Not `job_id`, `client_ip`, `client_host` or a name starting with `_`, which the engine sets. |
| `max_size` | bytes, or a size | `10MB` | The largest file taken: a number of bytes, or a number with `KB`, `MB` or `GB` (1024s). |
| `types` | list | any | The media types taken: `image/png`, or `image/*`. The type is the one the client sends; the bytes aren't checked. |
| `required` | bool | true | Whether a request without the file is refused. A file left out is `null` in the data (`[]` with `multiple`). |
| `multiple` | bool | false | Whether several files can arrive under the name. The data gets a list of descriptors. |
| `max_count` | number | 10 | With `multiple`, how many. |
| `keep` | seconds, or a time | `1h` | How long the bytes are kept: a number of seconds, or a number with `s`, `m` or `h`. |

A step reads the bytes with `file_bytes(data["avatar"])`, or opens
`file_path(...)`: in Python from `octopus_live`, in Rust from
`octopus_live_engine` (`file_bytes(&input["avatar"])`), in .NET as
`UploadedFiles.ReadBytes(input["avatar"])` and `UploadedFiles.GetPath(...)`,
in Go as `octopus_live.FileBytes(in["avatar"])` and `FilePath`, and in Java
as `UploadedFiles.fileBytes(in.get("avatar"))` and `filePath`. The job store, the
traces, the visualizer and `?raw=true` hold the descriptor only. The bytes
are kept in a private temporary directory, in the process that took the
request, until the file's `keep` runs out, the step calls
`discard_file(...)`, or the engine closes (an app's shutdown, after its
background work, D42). A step that asks later, or in another process (a
restarted engine, another worker), gets `UploadGone`, a 410 that isn't
retried. So a job that waits for a signal longer than `keep` can't read its
file: copy what you need into your own storage in the first step.

A client whose upload timed out can send it again under the same `X-Job-ID`:
the same files and fields get the first answer, and the job doesn't run
again ([Job IDs and repeats](#job-ids-and-repeats), D44). A repeat that runs
nothing, answered or refused, lets go of the files it sent at once.

A request the route can't take is answered before a job starts, with no
`X-Job-ID`, and its files aren't kept:

| Answer | `error` | When |
|---|---|---|
| 415 | `UnsupportedMediaTypeException` | The body isn't `multipart/form-data`, or a file's type isn't in `types`. |
| 413 | `PayloadTooLargeException` | A file is over its `max_size`, or the body is over what the route's files allow together, plus 1 MB for the text fields. A body that says so in `Content-Length` isn't read. |
| 400 | `MissingFileException` | A required file is missing. |
| 400 | `BadRequestException` | A file the route doesn't name, text in a file's field, more files than allowed, or a body that doesn't parse. |

The blueprint's middlewares decide before the route reads the body. On
.NET, from its release after 13.0.0, none of them is given a files route's
body (D49): a caller they refuse is answered without the body being read,
and the route reads it no further than its cap, set before anything can
read. So there the payload check checks only its `required_headers`; what
the body may hold is what the route's `files` say. Up to 13.0.0 .NET read
every body whole before the first middleware, bounded only by Kestrel's
limit. Python, Rust, Go and Java still give the payload check the
multipart body, so its `max_body_size_bytes` applies too, and its
`require_json_body` refuses the upload: leave the route out of it with
`excludes`.

The API docs at `/docs` show the route's form: the `input_model`'s fields,
then a file picker for each file that says what it takes ("Takes image/png
or image/jpeg, up to 5 MB."), and its types in the body's `encoding`. On
.NET, from its release after 13.0.0, the route also lists its `400`, `413`
and `415` (`UploadRefused`: `error`, `detail` and `status_code`) and, with
an `input_model`, the `422`; up to 13.0.0 its form had only the files.

Every SDK takes files (D45; the core reads the body for Rust and .NET,
and Go and Java read it the same way). A mistake in `files` (an unknown
key, a `max_size` that isn't a size, a name given twice, `max_count`
without `multiple`, files on a `GET` or `DELETE` route) fails the
blueprint's load. On .NET, a blueprint built in code rather than
loaded from YAML carries no `files`.

### Job IDs and repeats

Each request runs as a job. A client names the job in the `X-Job-ID` header,
or else in the body's `job_id`; otherwise the engine makes a new ID, `job_`
and a random UUID. Python, .NET and Java take the client's ID; Go and Rust
only when the service enables `AllowClientJobIDs` / `allow_client_job_ids`.
`X-Request-ID`, `X-Correlation-ID`, the
[`CorrelationIdMiddleware`](#built-in-middlewares)'s header, `?job_id=` and a
`{job_id}` path segment never name a job (decision D32): tracing headers are
often shared by a whole chain of calls. Job IDs are opaque: don't parse them.

A job ID is an idempotency key. A request with an ID the engine already has
runs nothing, and is answered by who sent it and what they sent:

| The repeat | Answer |
|---|---|
| The same caller and the same request, the job finished | The first answer again, with its code: a completed job's output, a failed or rolled-back job's failure. |
| The same caller and a different request | `422 JobIdReused` |
| Another caller, or another workflow or route | `409 JobIdInUse` |
| The job is still running | `409 JobInProgress` |
| The job waits for a [signal](#waiting-for-a-signal) | Its paused `202` again, as `result/<job_id>` answers |

- **The caller** is who the auth middleware recorded: `auth`, `client_id` and
  `user_id` (see [Who called, and how](#who-called-and-how)). Where no auth
  middleware covers the route, every caller is the same anonymous caller, so
  only the request tells two repeats apart.
- **The request** is compared by the SHA-256 of what the client sent, as
  canonical JSON: the body, query and path values, without `job_id`,
  `client_ip`, `client_host` and keys starting with `_`. Values middleware
  put in the data are left out too: a key holding what middleware recorded
  for it, under `_injected_<key>` or in `_auth_claims`, such as a token's
  claims copied under their bare names. So a retry with a refreshed token
  (a new `iat` and `exp`) is the same request. The same request from
  another address replays; one that adds or drops a query value (`?raw=1`
  included) is `422`. An uploaded [file](#files) counts by its `filename`,
  `content_type`, `size` and `sha256`, not the `id` the engine gave it
  (D44), so the same file sent again is the same request.
- **A refusal** runs and saves nothing, and names nothing of the job:

  ```json
  {"error": "JobIdInUse", "detail": "Job ID 'order-77' is already in use.",
   "status_code": 409, "job_id": "order-77", "status": null}
  ```

  The job ID is in `X-Job-ID`; there is no `X-Execution-Status`. `/initiate`
  answers a refusal the same way.
- **Repeats survive a restart with a store.** The engine checks the jobs it is
  running, then its replay cache (in memory, for a limited time and number of
  jobs), then the [`persistence:`](#persistence) store. So with a store, a
  repeat is answered by these rules after a restart too. Without one, the
  cache is all there is, and once it forgets a job the same ID runs again.
- **A stored job is never overwritten.** A client that wants to try a failed
  job again sends a new ID. A job stored before D32, which doesn't record who
  sent it, is `409 JobIdInUse`. A job left `RUNNING` by a process that stopped
  is `409 JobInProgress`.
- **From code**, `execute` and `initiate` with a `job_id` follow the same
  rules, as one trusted caller.

These rules are in core 0.10.0, Python 9.0.0, .NET 8.0.0, Rust 7.0.0,
Java 8.0.0 and `go/v1.8.0`. Core 0.10.0, .NET 8.0.0, Rust 7.0.0 and
`go/v1.8.0` count a token's claims as part of the request, so a retry with a
refreshed token is `422 JobIdReused`; core 0.10.1, .NET 8.0.1, Rust 7.0.1
and `go/v1.8.1` leave them out, as do Python 9.0.0 and Java 8.0.0. Before
them, `X-Request-ID` and `X-Correlation-ID` (and `?job_id=`) named the job
too, a repeat replayed the first answer to anyone, and a failed job's ID ran
it again.

## Steps

```yaml
steps:
  - id: step_charge
    description: "Charge the customer's card."
    activity: ChargeCard
    timeout_seconds: 10
    retry_policy:
      max_attempts: 3
    compensation: RefundCard
```

### What a step does, in order

A step can combine several keys. The engine checks them in this order:

1. [`await_signal`](#waiting-for-a-signal): pause the job. Nothing else on the step runs, and the job resumes at the next step.
2. [`delay_seconds`](#timeouts-delays-and-retries): wait.
3. [`settle` / `terminate`](#ending-early-and-jumping): end the job, successfully.
4. [`compensate` / `rollback`](#sagas-compensation-and-pivot): end the job and undo the completed steps.
5. [`condition` / `conditions`](#conditions): decide the branch. A false condition skips the step's own work (D1).
6. [`loop`](#loops), or else [`activity`](#activities-and-data) (in the background with [`async`](#background-steps-and-signals)).
7. The chosen branch's steps, which see the step's output (D21).
8. [`pivot`](#sagas-compensation-and-pivot).
9. [`jump_to` / `jump_to_step_index`](#ending-early-and-jumping).

So a step with `settle: true` and an `activity` ends the job without running
the activity, and so does one with `compensate: true`: it rolls back every
time. A `settle` step with a condition or branches is refused when the
blueprint loads, since it would settle before they were checked; put the
settle step in a branch instead (see [Ending early](#ending-early-and-jumping)).
The same goes for an `await_signal` step: a condition or branches on it are
refused, so to wait only sometimes, put the wait in a branch.
To undo the earlier steps only when an activity fails, leave
`compensate` off; a failed step already starts the compensations.

### Activities and data

| Key | Type | Meaning |
|---|---|---|
| `id` | string | The step's name. Keep it unique in the workflow: traces, the visualizer, `jump_to` and error messages use it. |
| `description` | string | Shown in the visualizer. |
| `activity` | string | The name of a function registered in code. It gets the job's data so far, and the map it returns is merged into the data. An activity name nobody registered fails the step. |
| `is_output` | bool | The step's output is the route's response. Alias: `output`. |

**What a route answers with.** The output of the last step that ran with
`is_output: true`. If no step has it, the route answers with the **first**
completed step's output, not the last one. Mark the step you mean. If no step
ran an activity, the answer is the job's data.

### Branches

A step with a condition picks a branch: `then_steps` when the condition holds,
`else_steps` when it doesn't. The branch's steps run right after the step, then
the job carries on with the step after it.

```yaml
- id: step_pick_greeting
  condition:
    field: vip
    operator: equals
    value: true
    then_steps:
      - id: step_vip_greeting
        activity: VipGreeting
    else_steps:
      - id: step_greeting
        activity: Greeting
```

| Key | Where | Meaning |
|---|---|---|
| `then_steps`, `else_steps` | step, or inside `condition` | The branches. Aliases on the step: `then`, `else`. |
| `branching_step` | step | A label marking the step as a branch. It doesn't decide anything itself: with no condition, the `then` branch runs. |

A step with **both an activity and a condition** runs its activity only when
the condition holds (D1). When it holds, the activity runs first, then the
`then` branch, which sees the activity's output (D21). When it doesn't, the
activity is skipped and the `else` branch runs.

The visualizer records each decision as a `condition` trace, with the fields
the condition read and the branch it took (D20).

For how to write the condition itself, see [Conditions](#conditions).

### Loops

`loop` (or `for_each`) runs the step's activity once per item of a list.

```yaml
- id: step_reserve_each
  activity: ReserveItem
  loop:
    items_field: line_items      # the list is in the job's data
    item_variable: line          # each call sees it as `line`
    max_iterations: 50
    continue_on_error: true
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `items_field` | string | — | The data field holding the list. `items` given as a string means the same. |
| `items` | list | — | A fixed list to loop over, written in the blueprint. |
| `item_variable` | string | `item` | The name each item gets in the activity's input. The input also has `_item` (the item) and `_index` (from 0). |
| `max_iterations` | number | 100 | At most this many items; the rest are left out. |
| `continue_on_error` | bool | false | When an item fails, record it and go on. Without it, the first failure fails the step. |
| `collect` | string | — | A data field that gets each item's outcome when the loop ends; see below. |

Each item's output is merged into the job's data as it comes back, so the
next item, and the steps after the loop, see it; a key two items both return
keeps the later value. When the loop ends, `<step_id>_results` holds every
item's output in order.

The step's trace output has `iterations`, `results` (each item's output, in
order) and `failures` (`item <i>: <error>`), as empty lists when there's
nothing to report. With `continue_on_error`, a failed item's result is
`{"_error": ..., "_index": ...}` (D19).

#### Collecting each item's outcome

For a batch, name a field in `collect`. When the loop ends, that field holds
which items succeeded, with their output, and which failed, with the error,
in item order (D22):

```yaml
- id: step_charge_each
  activity: ChargeOrder
  loop:
    items_field: orders
    item_variable: order
    continue_on_error: true
    collect: batch
- id: step_report
  activity: ReportBatch      # reads batch.succeeded and batch.failed
```

```json
"batch": {
  "total": 3,
  "succeeded": [
    {"index": 0, "item": {"id": "A-1"}, "output": {"charged": 10}},
    {"index": 2, "item": {"id": "A-3"}, "output": {"charged": 7}}
  ],
  "failed": [
    {"index": 1, "item": {"id": "A-2"}, "error": "card declined"}
  ]
}
```

`total` counts the items the loop ran. Without `continue_on_error`, the first
failed item ends the loop and fails the step, and the field still holds the
items run so far, the failed one included, in the failed job's stored data.

The field is part of the job's data, so it lives and goes with the job; there
is nothing to clean up. An activity shouldn't try to accumulate results by
changing its input in place (`payload["batch_results"].append(...)`): each
item's activity gets its own copy of the data, and on the core (Python,
.NET, Rust) a change to it is lost. Return the item's result instead, and
read it from the `collect` field.

`collect` needs the Rust SDK 1.2.0, `octopus-live-wire` 1.4.0 for Python
(with `octopus-core` 0.3.0), OctopusLiveWire 2.1.0 for .NET, `go/v1.2.0`, or
the Java `octopus-live-wire` 2.1.0. Earlier versions ignore the key and write
nothing.

### Timeouts, delays and retries

```yaml
- id: step_call_bank
  activity: CallBank
  timeout_seconds: 5
  delay_seconds: 0.5
  retry_policy:
    max_attempts: 4
    initial_interval_ms: 200
    backoff_coefficient: 2
    maximum_interval_ms: 2000
```

| Key | Where | Default | Meaning |
|---|---|---|---|
| `timeout_seconds` | step | no limit | The longest one attempt of the activity may take. Past it, the attempt fails with `ActivityTimeout` (504) (D17). |
| `delay_seconds` | step | 0 | Wait this long, in seconds (fractions allowed), before the step runs. |
| `max_attempts` | retry | 1 | Attempts in all, the first one included. |
| `initial_interval_ms` | retry | 200 | The wait before the second attempt, in milliseconds. |
| `backoff_coefficient` | retry | 2 | Each wait is the previous one times this (at least 1). |
| `maximum_interval_ms` | retry | no cap | The longest wait between attempts. |

A failure is retried until the attempts run out, except (D35):

- an error that carries a 4xx status of its own (a validation error, say,
  or an exception with a 4xx `status_code` or `code`);
- an error that an `exceptions` entry naming its type (or a base type, or
  a word of its message) answers with a 4xx `code` the entry gives: the
  step's own entries, then the middlewares'. A declined card mapped to
  `code: 402` is charged once. A catch-all (`*`, `exception`, `error`), the
  global handler and an entry without a `code` don't stop retries.

Up to the release before D35 only the first counted, so a step whose entry
mapped an error to 402 ran `max_attempts` times and then answered 402.

A loop step's items each run under the step's `retry_policy` and
`timeout_seconds` (in Python's own engine from 10.0.0; before, once each,
with no time limit). The step's trace records the number of attempts, and
the timeline (`/timeline/<job_id>`) shows it as each step's `attempts`
(Python's timeline from 10.0.0; the others already did).

**What a timeout stops.** Past `timeout_seconds` the step stops waiting
and the attempt fails, but whether the call itself stops depends on the
engine:

| Engine | The timed-out call |
|---|---|
| Python (on the core, or its own engine) | An `async def` activity is cancelled (decision D39; on the core, half a second after the step fails); a plain function runs on in its worker thread. |
| Go | Its `ctx` is cancelled: it stops when it checks the context. |
| Java | Its thread is interrupted: it stops when it reacts to the interrupt. |
| .NET (on the core) | The activity's `CancellationToken` is cancelled when the step's time is up: it stops when it checks the token or passes it on (`HttpClient`, `Task.Delay`, a database call). A step without `timeout_seconds` gets a token that never fires. From 12.0.0; up to 11.0.0 every activity got `CancellationToken.None`. Whatever the activity throws once its token has fired (`TaskCanceledException`, say), the attempt fails as `ActivityTimeout`, from 13.0.0; in 12.0.0 an activity that stopped before the core did failed with its own exception, which no entry mapped (a 500 instead of the 504). |
| Rust (on the core) | Abandoned: it runs to its end in the background, and its result is dropped. |

A call that runs on keeps its side effects, and with a `retry_policy` the
next attempt can start while it still runs. Give an activity that can time
out its own deadline (a client timeout shorter than `timeout_seconds`), or
make it safe to run twice.

On the core, an activity can read the time it has left:
`octopus_core.activity_time_left()` in Python (seconds, or `None` without
`timeout_seconds`), `octopus_core::deadline::activity_time_left()` in Rust,
`octopus_activity_time_left()` in the C ABI (negative without a limit),
from inside the call. Use it to give a client call its own timeout.

*History:* up to core 0.11.0 (Python 10.0.0), Python's default engine
abandoned a timed-out `async def` activity like any other: it ran to its
end after the step had failed, so a slow payment gateway still charged
the card after the `504`.

### Background steps and signals

```yaml
- id: step_email
  activity: SendReceiptEmail
  async: true
  input: [email, order_id]

- id: step_wait_for_approval
  await_signal: manager_approval
  timeout_seconds: 86400
```

| Key | Type | Meaning |
|---|---|---|
| `async` | bool | Run the activity in the background; the job doesn't wait for it. In hybrid mode it goes to Temporal. The stored job records `ASYNC_COMPLETED`, or `ASYNC_FAILED` with the error (D7). Alias: `is_async`. |
| `input` | list | The only data fields (plus `job_id`) a background step gets, as they are. Without it, the step gets all the data except [masked](#masking) fields, and a masked field deeper in the data is masked (D25). On an `await_signal` step, the paused job keeps only these fields (plus `job_id`). |
| `await_signal` | string or map | Pause the job until a signal arrives: a name (a person's signal), or the long form, a map for a person's or a webhook's signal. See [Waiting for a signal](#waiting-for-a-signal). Can't be combined with `async`. Alias: `human_step`. |
| `timeout_seconds` | number | On an `await_signal` step: how long to wait. When it passes, the job resumes with `signal.timed_out: true`. |

### Waiting for a signal

Decision D24. A step with `await_signal` pauses the job until a signal
arrives, from a person or from another system's webhook. The job then
resumes with `signal` in its data, which the steps after it read:
`{name, data, by, timed_out, received_at}`.

```yaml
# A person's signal: the short form.
- id: step_wait_approval
  await_signal: manager_approval          # alias: human_step
  timeout_seconds: 86400

# The long form.
- id: step_wait_approval
  await_signal:
    name: manager_approval
    source: human                         # the default
    roles: [finance_manager]              # who may send it
    fields:                               # what its data must hold (D37)
      approved: boolean
      note: string?                       # ? : optional
      level: {type: string, required: false, enum: [low, high]}
  timeout_seconds: 86400

- id: step_wait_payment
  await_signal:
    name: payment_result
    source: webhook
    events: [payment.succeeded, payment.failed]
    event_field: type                     # body path of the event's name
    correlate:
      body: data.object.metadata.order_id # body path of the value to match
      job_field: order_id                 # job data field it must equal (default: job_id)
    verify:
      hmac_sha256: {header: X-Signature, secret_env: PAYMENT_WEBHOOK_SECRET}
  timeout_seconds: 1800

- id: step_decide
  condition:
    rule: "signal.name == 'payment.succeeded'"
    then_steps:
      - {id: step_ship, activity: ShipOrder}
    else_steps:
      - {id: step_cancel, activity: CancelOrder}   # failed, or timed out
```

| Key | Kind | Meaning |
|---|---|---|
| `name` | both | The wait's name. Required. |
| `source` | both | `human` (the default) or `webhook`. |
| `roles` | human | The signal is taken only from a caller whose verified claims (or API key, D31) hold one of these roles; the engine API key alone isn't enough. Without `roles`, the signal route needs the engine API key. |
| `allow_self` | human | `true` lets the caller who started the job send the signal. By default self-approval is refused (`403`), by the verified `sub`. |
| `fields` | human | What the signal's data must hold (D37), checked before the wait is taken. A field's type is `string`, `number`, `integer`, `boolean`, `object`, `array` or `any`; a type ending in `?` is optional, every other field required. The long form `{type, required, enum}` lists the values it may take. A field that isn't listed is refused, so a misspelling is caught. Data that doesn't fit answers `422 SignalDataInvalid` naming every problem, and the job keeps waiting for a signal that fits. Without `fields`, any data is taken. |
| `events` | webhook | The event names that end the wait. Default: `[name]`. |
| `event_field` | webhook | Where the event's name is in the body (a dotted path). Without it, the event is `name`. |
| `correlate` | webhook | How a signal sent to the shared URL finds its job: the value at `body` must equal the job's `job_field` (default `job_id`). Without it, only the job's own URL works. |
| `verify` | webhook | Required. `hmac_sha256: {header, secret_env}` (the header holds the hex HMAC-SHA256 of the raw body; a `sha256=` prefix is accepted), or `api_key: {header, secret_env}` (the header holds the secret). The secret is read from the environment variable on each request; while it is unset, every request is refused. |

*History:* up to core 0.11.0 and `go/v1.9.0`, a wait had no `fields`: the
wait was taken first and the steps after it got whatever data was sent, so
`{"aproved": true}` resumed the job without `approved`, and a second signal
couldn't correct it (`404 NoSuspension`).

`timeout_seconds` is how long to wait. When it passes, the job resumes
with `signal` set to `{name, data: {}, by: {}, timed_out: true,
received_at}`. On the step, `input` limits the data the paused job keeps
(plus `job_id`).

**The paused answer.** The request that reaches the wait, on `/execute` or a
declared route, answers `202 Accepted`, with `Location` (the job's
`status_url`), `X-Job-ID` and `X-Execution-Status: AWAITING_SIGNAL`:

```json
{"job_id": "job_5f0c…", "status": "AWAITING_SIGNAL", "waiting_for": "manager_approval",
 "expires_at": "2026-12-13T19:30:00.000000000Z",
 "status_url": "/api/v1/refunds/result/job_5f0c…",
 "output": {"message": "check your phone"}}
```

`expires_at` is null without `timeout_seconds`. `output` is what the route
returned before the wait (a prompt to the client), and is there only when
it returned something. The answer never includes a signal URL: whoever
started the job mustn't be handed the means to approve it. In code,
`execute_sync` returns the state with `AWAITING_SIGNAL`.

**Routes.** Under `/api/v<version>/<workflow>`:

| Route | Answers |
|---|---|
| `GET result/<job_id>` | `202` with the paused answer while the job waits (or runs); `200` with what the request that started it would have answered once it completed; the route's error response if it failed or rolled back; `404` for a job this workflow doesn't have. Masked fields stay masked. For whoever started the job (its verified `sub`), a caller with the wait's `roles`, or the engine API key. |
| `POST signal/<job_id>` | A person's signal. The name comes from `?signal=` or the body's `signal`; the body is the signal's `data`, and `by` is the caller's verified claims. The job resumes inside the request, which answers `200` with `{job_id, status, output}`. `409 SignalMismatch` for another name, `404 NoSuspension` when no wait is open, `403` for a caller without the wait's `roles` or the job's own starter, `422 SignalDataInvalid` (with `job_id` and `status: AWAITING_SIGNAL`) for data that doesn't fit the wait's `fields`. The checks come in that order: a caller the wait refuses never learns its fields. |
| `POST webhook/<name>/<job_id>` | A webhook's signal, on the job's own URL, for providers that take a callback URL per request. Activities before the wait find the path in the job's data as `_signal_paths.<name>` (the host adds its public base URL); answers leave it out. |
| `POST webhook/<name>` | A webhook's signal on the shared URL, for providers with one fixed URL; the job is found with `correlate`. |

A webhook's request is checked in this order:

1. **Verify** the raw body against `verify`. Failure answers `401` and keeps
   nothing.
2. **Read the event** at `event_field`. An event not in `events` answers
   `200 {"ignored": true}`, so the provider doesn't retry it.
3. **Find the job**, and take its wait. Taking is atomic: the job resumes
   at most once. The answer is `202 {"job_id", "status": "accepted"}` at
   once, and the job resumes in the background with `signal.name` the
   event, `data` the parsed body, and `by` `{"source": "webhook", "name":
   <wait name>}`.
4. **A second delivery**, or one after the wait timed out, answers `200
   {"status": "already_received"}`. Nothing runs.

A signal that arrives before its job reaches the wait is kept (`202`) and
delivered when the job gets there; the wait then ends at once. It is kept
for the wait's `timeout_seconds`, or an hour without one, then dropped and
logged. On a job's own URL the job must exist: a job this workflow doesn't
have answers `404 NotFound` and keeps nothing, since the job is stored from
the request that starts it, before an activity can hand its URL out. A body
that isn't a JSON object answers `400`; so does a shared-URL body without
the `correlate` value.

*History:* up to core 0.10.1 (Python 9.0.0, .NET 8.0.1, Rust 7.0.1) and `go/v1.8.1`, a
job's own URL for a job that didn't exist answered `202` and kept the
signal, so a callback URL built wrong failed silently.

Auth middlewares run on the webhook routes like any other: exclude them
(`excludes: ["/api/v1/orders/webhook/*"]`) for a provider that can't send your
token. Webhooks prove themselves with `verify`.

**Waits outlive a restart on a persistent store** (decision D38). With
SQLite, Postgres, MySQL, SQL Server, DuckDB or Redis (the core's stores, or
Go's), a job's wait is kept in the store with the job, in a table
`octopus_waits` (Redis: the hash `<prefix>:waits`). An engine that starts
on the store reads the waits back as soon as its store is set:

- `POST signal/<job_id>` and a webhook on the job's own URL resume the job,
  on whichever engine on the store takes the signal;
- a wait's timeout fires on time; one that passed while no engine ran
  fires a few seconds after the engine starts, once its blueprint is
  loaded;
- a wait is taken once, however many engines share the store: the others
  answer `404 NoSuspension`.

What isn't kept:

- **In-memory stores.** A restart loses the jobs too.
- **A store of your own** set in code (a Python store object, a .NET
  `IStateStore`) keeps the jobs but not their waits. Rust can implement the
  core's `IWaitStore` and answer it from `IStateStore::waits`; Go's
  `IWaitStore` works the same way. Rust and Go can also plug in a wait store
  of their own (`set_suspension_store`, `SetSuspensionStore`).
- **Early signals.** A webhook kept for a job that hasn't reached its wait
  is held in memory. Only a job that was running when the engine stopped
  can be owed one, and that job doesn't resume either.
- **The shared webhook URL** (`correlate`) finds the waits this engine
  holds: those it paused and those it read back at start. A wait another
  running engine paused since is found on the job's own URL.

*History:* up to core 0.11.0 (Python 10.0.0, .NET 9.0.0, Rust 8.0.0) and
`go/v1.9.0`, waits were held in memory only. On a persistent store a
paused job still answered `202` after a restart, but `POST
signal/<job_id>` answered `404 NoSuspension`, its timeout never fired,
and a webhook for it was kept as an early signal that was never taken.

Where it works: the core from 0.9.0, Rust from 6.0.0, .NET from 7.0.0 and
Python from 8.0.0 (all three on core 0.9.0), and Go from `go/v1.7.0`. Go up to
`go/v1.6.0` waits for a person's signal (the short form) and can't parse the
long form; Python's own engine (without the core) and Java refuse
`await_signal` (Python from 3.0.0 to 7.0.0 on either engine, Java from
3.0.0); .NET before 7.0.0 pauses but can't send a signal.

### Sagas: compensation and pivot

```yaml
- id: step_reserve
  activity: ReserveStock
  compensation: ReleaseStock

- id: step_charge
  activity: ChargeCard
  compensation: RefundCard

- id: step_ship
  activity: CreateShipment
  pivot: true              # once shipped, don't undo the steps before it

- id: step_cancel_if_flagged
  condition:
    field: fraud_flag
    operator: is_true
    then_steps:
      - id: step_rollback
        compensate: true
        reason: "Order flagged as fraud"
```

| Key | Type | Meaning |
|---|---|---|
| `compensation` | string | The function that undoes this step. It gets the job's data as it was when the step completed. |
| `pivot` | bool | Once this step has run, the steps before it are no longer compensated if a later step fails (D9). |
| `compensate` | bool | Stop here: compensate the completed steps and end the job as `ROLLED_BACK`, with `reason` as its error. Aliases: `rollback`, `trigger_compensation`. |
| `status_code` | number | On a `compensate` step: the HTTP status its rollback answers, from 400 to 599 (D34). Without it, 500. |

A `compensate` step's answer is `{"error": "Compensated", "detail":
<reason>, "status_code": <code>, "job_id", "status": "ROLLED_BACK"}`. No
`exceptions` entry or global handler applies to it: nothing raised. Up to
the release before D34 it always answered 500, and the core and Go showed
"An internal error occurred" in place of the reason.

When a step fails, the steps that completed before it are compensated, newest
first. The failed step's own compensation doesn't run: an activity that fails
partway cleans up after itself (D10). A compensation's output is merged into
the job's data, so the final state shows what was undone (D4).
[`compensation_mode`](#top-level) decides whether compensations run inline or
in the background. In the background they run after the request has
returned, so the state it returns can't have their output. On the core it is
merged into the stored job's data when each one finishes, masked like the rest
of the job (D4); the other engines don't record it yet.

Each compensation leaves a trace in the job, after the step traces and in the order they ran, with the
step ID of the step it undoes followed by `.compensation` (`step_charge.compensation`)
and the compensation as its activity. Its status is `COMPENSATED` (with its
output), `FAILED` (with the error), `SKIPPED` (no activity has that name) or,
under `compensation_mode: async`, `DISPATCHED`. The state a request returns
keeps `DISPATCHED`; the stored job's trace becomes `COMPENSATED` or `FAILED`
when the compensation finishes (on the core; Go, Java and Python's own
engine run them inline only). A rolled-back job with no such trace undid
nothing, as after a pivot. Up to the release before D34 only the core
recorded these traces.

**A compensation that fails** (D34). Its trace is `FAILED` and the others
still run. The job stays `ROLLED_BACK`, and is `compensation_failed: true`:
its failure answer says so, and so do the job lists (`/api/jobs` and a
workflow's `jobs`), so jobs whose undo didn't complete can be found
without reading every timeline. Under `compensation_mode: async` the
answer goes first, so only the job lists show it, once the compensations
have run. The visualizer's step inspector shows
what became of the step's compensation, and the banner counts the ones that
ran.

### Ending early and jumping

| Key | Type | Meaning |
|---|---|---|
| `settle` | bool | End the job here as `COMPLETED`. The step's trace output is `{settled: true, reason}`. Alias: `terminate`. |
| `reason` | string | The message for `settle` (default "Workflow settled gracefully") or `compensate`. |
| `status_code` | number | On a `settle` step: the HTTP status a declared route answers when the job settles here, from 200 to 299. Without it, the route's own `status_code`. |
| `jump_to` | string | After this step, continue at the step with this `id`. Earlier ids are allowed, which makes a loop, so make sure a condition ends it. An id that is no step of the same flow (the workflow's steps, or the route's, branches included) is refused when the blueprint loads (from core 0.11.0; before, the jump was ignored). |
| `jump_to_step_index` | number | After this step, continue at this position (from 0) in the current step list. Alias: `rewind_to_step_index`. A position past the end is ignored. |

```yaml
- id: step_check_stock
  activity: CheckStock
- id: step_nothing_to_do
  condition:
    field: in_stock
    operator: is_false
    then_steps:
      - id: step_stop
        settle: true
        reason: "Nothing in stock; no order placed"
```

A settled job answers as one that reaches the end does: with the route's
`status_code` (200 by default) and the `is_output` step's output. A
`status_code` on the `settle` step answers with that code instead, so a
client can tell an order that was placed from one settled without placing
anything:

```yaml
api:
  - route: /api/v1/orders
    method: POST
    status_code: 201              # a placed order
    steps:
      - id: step_zero_total
        condition:
          field: total
          operator: less_than_or_equal
          value: 0
          then_steps:
            - id: step_finish_zero_order
              settle: true
              status_code: 200    # nothing was placed
      # ... the steps that place the order
```

The code is from 200 to 299: a settled job is `COMPLETED`, and a failure
takes its code from [`exceptions`](#error-mapping-exceptions). `204` answers
with no body. `?raw=1` answers with the same code, and the step's trace
output gains `status_code`. When the blueprint loads, these are refused,
naming the step: a code outside 200–299, `status_code` on a step that
doesn't settle, and a `settle` step with `condition`, `conditions`,
`branching_step`, `then_steps` or `else_steps` (decision D29).

The stored job records the code its request was answered with: a declared
route's own code or its settle step's, a failure's code, or `202` for a job
started with `POST /initiate`. The jobs lists (the visualizer's, `/api/jobs`
and a workflow's `/jobs`) show it, with `settled_by`, the step that settled
the job. A job that has none, such as one started from code or stored
before, is listed as before: 200 when completed, its failure's code when
failed.

In the visualizer each `settle` step has an end of its own, such as "✅ 200
OK · SETTLED", with the step's code, lit when the job ended there, and
nothing after the step joins it. Its inspector shows the reason. A settled
job's answer still goes through
the `post-request` middlewares, so with any of those the settle end follows
the egress guards.

## Conditions

A step's condition can take three forms.

**One test**, under `condition`:

```yaml
condition:
  field: order.total          # a path into the job's data
  operator: greater_than
  value: 1000
  then_steps: [...]
  else_steps: [...]
```

**A group**, under `conditions`: `match: all` holds when every test does,
`match: any` when at least one does.

```yaml
conditions:
  match: all
  conditions:
    - field: order_total
      operator: greater_than
      value: 1000
    - field: customer_tier
      operator: equals
      value: VIP
then: [...]
else: [...]
```

**An expression**, under `condition.rule`:

```yaml
condition:
  rule: "is_admin == true or (security_level >= 5 and not locked)"
  then_steps: [...]
```

| Key | Meaning |
|---|---|
| `field` | The path to test. Dots go into maps and `[n]` into lists: `order.items[0].sku`. A missing field is null. Alias: `variable`. |
| `operator` | One of the operators below. An operator no engine knows (say `greater_then`), in a condition or a group, is refused when the blueprint loads (D3, from core 0.11.0; before, it was false). |
| `value` | What to compare with. Not needed for `is_null`, `is_true` and the like. |
| `match` | In a group: `all` (default) or `any`. |
| `rule` | An expression; see below. A rule that doesn't parse is refused when the blueprint loads (D2). |

### Operators

Operator names are case-insensitive. The short forms are aliases (D3).

| Operator | Aliases | True when the field… |
|---|---|---|
| `equals` | `eq`, `==`, `equal` | equals `value`. Numbers compare as numbers, even written as text: `"10"` equals `10.0`. |
| `not_equals` | `ne`, `neq`, `!=`, `not_equal` | doesn't equal `value`. |
| `greater_than` | `gt`, `>` | is greater. Numbers compare as numbers; anything else compares as text. |
| `greater_than_or_equal` | `greater_or_equal`, `gte`, `>=` | is greater or equal. |
| `less_than` | `lt`, `<` | is less. |
| `less_than_or_equal` | `less_or_equal`, `lte`, `<=` | is less or equal. |
| `in` | | is one of `value`: a list, or text with commas (`"DE, FR"`). |
| `not_in` | | is none of them. |
| `contains` | | contains `value`: a list holding it, or text with it inside. |
| `starts_with`, `ends_with` | | is text starting or ending with `value`. |
| `is_null` | `is_none`, `null`, `none` | is missing, null or empty text. |
| `is_not_null` | `exists`, `not_null`, `is_not_none`, `not_none` | has a value. |
| `is_true`, `is_false` | `true`, `false` | is true or false. `"yes"`, `"1"`, `"no"` and `"0"` count too. |
| `regex_match` | `regex`, `matches`, `matches_regex`, `pattern`, `=~` | matches the regular expression in `value` (RE2 syntax, like Go's). |
| `not_matches` | `not_regex`, `!~` | doesn't match it, or is missing. |
| `is_business_day` | `is_weekday` | is a date on a Monday to Friday. A missing field, `now` or `today` means today. With `value: false`, true on a weekend instead. |
| `older_than_days` | `days_older_than`, `age_greater_than_days` | is a date at least `value` days ago. |

### Rule expressions

A `rule:` combines comparisons:

- comparisons: `==`, `!=`, `<`, `<=`, `>`, `>=`;
- `and`, `or` and `not` (also `&&`, `||`, `!`), with parentheses;
- field paths, as for `field`: `applicant.score`, `items[0].qty`;
- values: numbers, `'text'` or `"text"`, `true`, `false` and `null`;
- a path on its own tests that the field is truthy: `rule: "vip and not blocked"`.

`and` binds tighter than `or`.

## Error mapping (`exceptions:`)

An `exceptions:` list on a step or a middleware turns an error into an HTTP
answer, and can run a function when it happens.

```yaml
- id: step_check_name
  activity: CheckName
  exceptions:
    - exception: name is required        # part of the error message
      code: 400
      message: 'Tell us your name: send {"name": "..."}'
    - exception: PaymentDeclined         # an error type
      code: 402
      message: "Your card was declined."
      activity: LogDecline
      async: true
      headers:
        Retry-After: "60"
```

| Key | Meaning |
|---|---|
| `exception` | What to match: an error type name (case-insensitive), or text that appears anywhere in the error's message (D8). An error also matches an entry naming one of its base types (D14). Alias: `name`. |
| `code` | The HTTP status to answer with; 400 when not given. Alias: `status_code`. A 4xx `code` given on an entry that names the error also stops the step's retries (D35, see [retries](#timeouts-delays-and-retries)). |
| `message` | The text the caller gets, in place of the error's own. Alias: `detail`. |
| `activity` | A function to run when the entry matches; see below for what it gets. Alias: `handler_activity`. |
| `async` | Run that function in the background. Aliases: `is_async`, `fire_and_forget`. |
| `headers` | Headers to add to the error answer. |

**A step's entry's `activity`, or the global handler's,** runs when a step
fails and that entry maps the failure. It doesn't get the step's input: it
gets the failure, with the job's data under `data`:

```json
{"exception": "OutOfStockError", "error": "OutOfStockError",
 "error_type": "OutOfStockError", "error_message": "INK-04 is out of stock",
 "message": "Sorry, that item is sold out.", "status_code": 409,
 "job_id": "job_...", "workflow_name": "shop",
 "failing_step_id": "step_check_stock", "route": "/api/v1/orders",
 "path": "/api/v1/orders", "method": "POST", "client_host": "127.0.0.1",
 "timestamp": "2026-12-24T05:00:00Z", "data": {"lines": ["..."]}}
```

`error_message` is the error's own text and `message` what the client is
told (the entry's `message`, or the error's). So a handler reads the order
from `payload["data"]["lines"]`, not `payload["lines"]`. Java and Python
also send `stack_trace` (and `traceback`, the same). `client_host` is the
caller's address in Python; the core, Go and Java send `127.0.0.1` for now.
`data` is the job's data as stored: masked fields are masked in the core
and Go, and real values in Java and Python. A handler with `async: true`
runs in the background, so if it fails nothing tells the caller: its
trace (`exc_<activity>`) records it.

**A middleware entry's `activity`** runs when that middleware refuses a
request. It gets the refusal and where it happened: `exception` and
`error` (the refusal's type), `message` (what the client is told),
`original_error`, `status_code`, `details`, `path` and `route`, `method`,
`client_ip` and `client_host`, and `auth_claims` when a bearer middleware
before it verified a token. Never the request's headers, query string or
body (D33): they carry the caller's credentials. Up to the release before
D33, Python and Java gave it every header (`Authorization` and `X-API-Key`
included) and the query string, and Java the body.

The error answer's body is
`{"error": "<type>", "detail": "<message>", "status_code": <code>}`, with
`details` when the error carries any. A failed job's answer also has
`job_id` and `status` (`FAILED` or `ROLLED_BACK`), and carries the matching
entry's `headers` (or the global handler's) next to `X-Job-ID`. Up to the
release before D33, Python answered a failed job with `{"detail": ...}`
alone, and only .NET sent the entry's `headers` (a step's or a
middleware's, not the global handler's).

The headers are kept with the job in every store, so a job answered from the
store, or a repeated job ID replayed from it (D32), sends them too. Up to
core 0.18.0, `go/v1.12.0` and Python 15.0.0 the SQL and DuckDB stores
dropped them (Python's own Redis store too), so with the jobs in SQLite, a
file or `:memory:`, .NET's answers came without them; Java's SQL store still
does.

`error` is the entry's `exception`, except for a catch-all and the global
handler, where it's the error's own type (a `ZeroDivisionError`, say), as
the entry's `activity` gets it in `error_type` and `exception`. Up to the
release before D33, the core gave the global handler's activity `*`.

**Which entry wins.** For a failed step, the engine tries, in order:

1. the failed step's own named entries (the error's type, or a word of its
   message);
2. the failed step's catch-all: an entry whose `exception` is `*`,
   `exception` or `error`;
3. each middleware's named entries, in the order the middlewares are listed;
4. a middleware's catch-all;
5. the [global error handler](#global-error-handler).

The first match wins, so a named entry beats a catch-all wherever it's
listed. With no match, the answer is a 500 with the error's own message. A
catch-all never stops retries: only a named entry's 4xx `code` does (D35).

*History:* up to core 0.11.0 (Python 10.0.0, .NET 9.0.0, Rust 8.0.0, Java
9.0.0, `go/v1.9.0`), a step's catch-all was never tried (D36): `*` matched
nothing, and `exception` and `error` matched only an error whose message
held the word (on Python's own engine and Java, `exception` matched every
error by its base type, and in Java `error` any type whose name held it), so
the global handler answered instead. Python's own engine didn't take `error`
as a middleware catch-all, and Java didn't take it at all.

## Global error handler

What to answer, and what to run, when an error matches no `exceptions` entry.

```yaml
error_handling:
  global_handler:
    activity: ReportIncident
    code: 500
    message: "Something went wrong. We've been told."
    async: true
    headers:
      X-Incident: "logged"
```

| Key | Default | Meaning |
|---|---|---|
| `activity` | — | The function to run. Required: without it the handler is ignored. |
| `code` | 500 | The HTTP status. |
| `message` | — | The text the caller gets. |
| `async` | false | Run the function in the background. Alias: `is_async`. |
| `headers` | — | Headers to add to the answer. |
| `include_stack_trace` | false | Read, but the core doesn't act on it. |

`global_exception_handler:` at the top level is the same block without the
`error_handling:` wrapper. When both are set, `error_handling.global_handler`
wins. The SDKs also have a call to set it from code
(`set_global_exception_handler` and its equivalents).

## Middlewares

Middlewares check each request before its steps run: authentication, rate
limits, validation and so on. They run in the order listed. A middleware that
refuses a request answers it with an error, and no steps run.

**Middlewares are the app's** (D46), as routes are. Every blueprint's
entries apply where their `includes` and `excludes` say, on any workflow's
route, in the order the blueprints loaded. A guard for `/api/v1/orders*` in
one blueprint covers that path whichever blueprint declares the route; use
`includes` to keep a middleware to your own paths.

- One middleware declared in two blueprints with different settings, paths
  or `auth` is two middlewares, each guarding its own paths: the shop's
  `ApiKeyAuthMiddleware` with key `k1` on `/api/orders*` and the reports'
  with `k2` on `/api/reports*` each take only their own key.
- An exact repeat (same name, settings, paths and `auth`) runs once.
- On a refusal, the middlewares listed before the one that refused still run
  their after-response part, so an audit listed first records the `401`.
- A refused request is a job of its own (D48): `job-mw-...`, `FAILED` at
  the step `ingress_guards`, with the guard's error and code, the path, the
  method and the client. It's listed with the workflow's jobs (the workflow
  whose route the path is), the answer carries its ID in `X-Job-ID`, and an
  audit listed first records it as `job_id`. Each refusal is a new job; it
  never takes the client's job ID. Python's own engine always did this (up
  to 15.0.0 it took the client's `X-Job-ID` and named the workflow from the
  path's segments). The core 0.19.0 (so Rust 12.0.0, .NET 13.0.0 and Python
  16.0.0 on the core) and `go/v1.13.0` do too; before, a refused request left
  no job there. Java doesn't yet.

Up to core 0.17.0 (so Rust 10, .NET 11's routes and Python 14 on the core)
and Go v1.11, the core and Go kept only the first declaration of a name,
and Python's own engine merged a repeat's paths into the first one. .NET up
to 11.0.0 ran a blueprint's middlewares only on its own routes, and Java
still does. A post-request entry ignored `includes` on the core and Go.

```yaml
middlewares:
  - name: BearerAuthAndClaimsMiddleware
    excludes: [/api/v1/login, /docs, /openapi.json]
    exceptions:
      - exception: UserNotAuthenticated
        code: 401
        message: "Log in first."
    config:
      jwt_secret: "change-me"

  - name: RateLimitMiddleware
    includes: [/api/v1/orders*]
    limit: 100                 # settings may also sit beside `name`
    window_seconds: 60

  - CorrelationIdMiddleware     # a bare name uses the defaults
```

| Key | Default | Meaning |
|---|---|---|
| `name` | — | A [built-in middleware](#built-in-middlewares), or one you register in code under this name. An unknown name is ignored, so check the spelling; the Python SDK logs a warning naming it (from `octopus-live-wire` 5.0.0). |
| `type` | `pre-request` | `pre-request` runs before the steps. `post-request` with an `activity`, and no built-in `name`, runs that function after each response. |
| `activity` | — | For `post-request` and `ResponseAuditMiddleware`: the function to run. |
| `async` | false | Run that function in the background. Alias: `is_async`. |
| `excludes` | — | Paths this middleware skips. Alias: `exclude`. |
| `includes` | — | If set, the only paths this middleware checks (for a post-request entry, the only paths it runs after). Alias: `include`. |
| `exceptions` | — | [Error mapping](#error-mapping-exceptions) for the errors this middleware raises, and for step errors (see "Which entry wins"). |
| `config` | — | The middleware's settings. Any other key on the entry is a setting too, so `limit: 100` beside `name` works like `config: {limit: 100}`. |

**Paths** in `excludes` and `includes`: an exact path (a trailing `/` doesn't
matter), or a pattern with `*` (any characters) and `?` (one character), such
as `/visualizer*`. `/health*`, `/favicon.ico`, `/favicon.png` and `/robots.txt`
are never checked.

The engine doesn't expand `${...}` variables in a blueprint. Read secrets from
the environment where the middleware allows it (as `jwt_secret` does), or
register the middleware in code.

### Built-in middlewares

Names are case-insensitive, and `_` and `-` are ignored, so
`rate_limit`, `RateLimit` and `RateLimitMiddleware` are the same middleware.
A name registered in code wins over a built-in's.

The Python SDK takes these names from `octopus-live-wire` 5.0.0. Up to 4.2.0
it took only the exact names in its own registry (each row's first name and a
few others), dropped any other name without a word, and ignored `activity`
and `async` beside the name, so `ResponseAuditMiddleware` always ran
`RecordResponseAuditLog`. Putting them under `config:` worked.

Java takes them from 5.0.0. Up to 4.0.0 it matched a name by its parts, so
`rate_limit` or `api_key` found nothing and any name containing "cache" or
"audit" became that built-in; it read typed settings such as `limit` only
beside the name, not under `config:`; and an audit without
`type: post-request` never ran. Go has always read these names; from
`go/v1.4.0` it also logs an unknown name, finds a middleware registered in
code by any spelling of its name, and mounts a middleware that two
blueprints name differently once.

| Name (aliases) | Settings (default) |
|---|---|
| `BearerAuthAndClaimsMiddleware` (`BearerAuth`, `BearerAuthAndClaims`, `JwtAuthMiddleware`, `JwtAuth`) | `jwt_secret` (the `OCTOPUS_JWT_SECRET` environment variable): checks HS256 JWTs, including `exp` and `nbf`. `token_header` (`Authorization`). With no secret and no validator registered in code, it refuses every request. Later middlewares see the token's claims; activities get them as `_injected_<claim>` (see [Who called, and how](#who-called-and-how)). Records the caller: `auth: jwt`, `user_id` (the `user_id` claim, else `sub`) and `client_id` (the `client_id` claim, else `azp`). `allow_anonymous` (false): let a request without a token on. |
| `ApiKeyAuthMiddleware` (`ApiKeyAuth`, `ApiKey`) | `api_keys` or `valid_keys`: the accepted keys, a list or a map from a name to a key or to `{key, roles}`. With neither, the keys in the `OCTOPUS_API_KEYS` environment variable, `name=key` or `name=key:role1\|role2` pairs separated by commas. `activity`: an activity that looks up a key no other key matches; `cache_seconds` (0): how long a caller it found is remembered. With no keys and no activity, it refuses every request. `header_name` (`X-API-Key`). Records the caller: `auth: api_key`, `client_id`, the key's name (or `key:` and 8 hex digits of its SHA-256, for a key in a list), and `roles`. `allow_anonymous` (false): let a request without a key on. See [Roles](#roles). |
| `RoleAuthorizationMiddleware` (`RoleAuthorization`, `RbacMiddleware`, `Rbac`) | `required_roles`: the caller needs one of them. Roles come from the auth middleware that accepted the caller: a token's `roles` or `role` claim, or an API key's roles. `roles_header`: a header (comma-separated) that gives the roles of a request nobody authenticated, for a gateway that sets it; without it, no header counts. See [Roles](#roles). |
| `RateLimitMiddleware` (`RateLimit`, `RateLimiter`) | `limit` or `default_limit` (60) requests per `window_seconds` or `window` (60). `key_by` (`client_ip`): `client_ip`; `user`, `user_id`, `sub` or `jwt_user` (the token's user); `api_key`; `tenant_id`; or `path`. `tier_limits`: a limit per tier, with the tier read from the `tier_claim` claim (`customer_tier`) or the `tier_header` header (`X-User-Tier`). `include_headers` (true): send the rate-limit headers. |
| `IpWhitelistMiddleware` (`IpWhitelist`, `IpFilter`, `IpFilterMiddleware`) | `allowed_ips` or `whitelist`; `blocked_ips` or `blacklist`. The client IP honours `X-Forwarded-For` only from proxies the host trusts. |
| `PayloadValidationMiddleware` (`PayloadValidation`, `ValidationMiddleware`, `Validation`, `InputValidationMiddleware`, `InputValidation`, `BadRequestMiddleware`, `BadRequest`) | `max_body_size_bytes` or `max_size` (10 MB). `required_headers`. `required_fields`. `require_json_body` (false). The only built-in that reads the request's body; on .NET not a route with `files`'s (D49, see [Files](#files)). |
| `CorrelationIdMiddleware` (`CorrelationId`, `RequestIdMiddleware`, `RequestId`) | `header_name` (`X-Correlation-ID`): read from the request, or generated, and echoed in the response. It is never the job's ID; see [Job IDs and repeats](#job-ids-and-repeats). |
| `RedisCacheMiddleware` (`RedisCache`, `CacheMiddleware`, `Cache`) | Caches responses in Redis. `ttl_seconds` or `ttl` (300). `methods`: which HTTP methods to cache. `key_strategy`: what goes into the cache key besides the method and path; a list of `claim:<name>`, `query` (every query parameter), `query:<name>` or `header:<name>`. `redis_url` or `dsn` (`127.0.0.1:6379`). `prefix` (`octopus:cache`). `header_name` (`X-Cache`): the hit/miss header. `cache_control_headers` (true). `?no_cache` or `?force_refresh` skips the cache. |
| `ResponseAuditMiddleware` (`ResponseAudit`, `AuditLogMiddleware`, `AuditMiddleware`) | Runs `activity` after each response; `async` runs it in the background. It gets the fields `fields` lists (which may add `client_ip` and `roles`), or by default `job_id`, `route`, `method`, `status_code`, `duration_ms`, `auth`, `client_id` and `user_id`; see [Who called, and how](#who-called-and-how). In the Python SDK `activity` defaults to `RecordResponseAuditLog` and `async` to true. |

### Who called, and how

The auth middlewares record who called (decision D30), and the response
audit and the activities can read it. From core 0.7.0 and every SDK's
release with it: Python 6.0.0, .NET 5.0.0, Rust 4.0.0, Java 6.0.0 and
`go/v1.5.0`.

| Field | Meaning |
|---|---|
| `auth` | How the caller authenticated: `jwt`, `api_key`, or what a middleware registered in code records. Null when nobody did. |
| `client_id` | The application that called: an API key's name, or a token's `client_id` claim (else `azp`). |
| `user_id` | The person who called: a token's `user_id` claim (else `sub`). An API key never sets it. |
| `roles` | The caller's roles: a token's `roles` claim (else `role`), or an API key's (decision D31). See [Roles](#roles). |

**Name your API keys**, so the audit says which caller it was:

```yaml
middlewares:
  - name: ApiKeyAuthMiddleware
    config:
      api_keys:                    # a name for each key
        checkout-web: "k-7f3a9c"
        partner-acme: "k-91be42"
```

A list of keys keeps working; a caller with a listed key gets `key:` and
the first 8 hex digits of the key's SHA-256 as its `client_id`, enough to
tell keys apart and see which to rotate. The key itself never reaches the
audit, the job or a log. Keys are compared in constant time.

**Keep the keys out of the blueprint** by leaving out `api_keys` and
`valid_keys`. The middleware then reads `OCTOPUS_API_KEYS` when the
blueprint loads, as `jwt_secret` falls back to `OCTOPUS_JWT_SECRET`:

```sh
export OCTOPUS_API_KEYS="checkout-web=k-7f3a9c, partner-acme=k-91be42"
```

**From code**, such as an app's configuration or a secrets store: Python's
`os.environ[...]` and Rust's `std::env::set_var` change the process's
environment, which the core reads. .NET's `Environment.SetEnvironmentVariable`
changes only .NET's copy on Linux and macOS, so .NET sets them through the
engine: `EngineOptions.JwtSecret`, `EngineOptions.ApiKeys` (name to key),
`EngineOptions.Environment` for any other variable the core reads (a
webhook's `secret_env`, `REDIS_URL`, ...), or
`OctopusLiveEngine.SetCoreEnvironmentVariable(name, value)` later. They are
the process's, as environment variables are. Up to .NET 11.0.0 only a
variable set before the process started reached the core.

Each entry is `name=key`, or `name=key:role1|role2` to give the caller
[roles](#roles), and the name is the caller's `client_id`, as in the map
above. Spaces around a name, key or role don't count, and a key may hold
`=` but not `,`, `:` or `|`. Keys in the blueprint win: with `api_keys` or
`valid_keys` given, even as an empty list, the variable isn't read. Every
API key middleware without keys of its own reads the same variable. From
core 0.8.0 and every SDK's release with it: Python 7.0.0, .NET 6.0.0, Rust
5.0.0, Java 7.0.0 and `go/v1.6.0`.

**`fields`** on the audit says what its activity gets, and nothing else:

```yaml
  - name: ResponseAuditMiddleware
    activity: WriteAuditLog
    config:
      fields:
        - job_id
        - route
        - status_code
        - auth
        - client_id
        - user_id
        - claim:tenant_id          # a claim of the caller's token
        - header:X-Request-ID      # a request header
        - query:channel            # a query parameter's first value
```

A field is a name (`job_id`, `route`, `method`, `status_code`,
`duration_ms`, `client_ip`, `auth`, `client_id`, `user_id` or `roles`), or
`claim:<name>`, `header:<name>` (matched case-insensitively) or
`query:<name>`. It arrives under the part after its prefix
(`claim:tenant_id` as `tenant_id`), and is null when the request has no
value for it, so the payload's shape never changes. `job_id` is the job the
request ran. Without `fields` the activity gets the default set: `job_id`,
`route`, `method`, `status_code`, `duration_ms`, `auth`, `client_id` and
`user_id`. Job data can't be listed: a step that needs the order belongs in
the workflow.

**Activities** get the caller as `_injected_auth`, `_injected_client_id`,
`_injected_user_id` (from core 0.11.0, Python 10.0.0, .NET 9.0.0, Rust 8.0.0,
Java 9.0.0 and `go/v1.9.0`) and `_injected_roles` (from the
D31 release), like other injected values, and never under the bare names,
so a `client_id` the request sends is left alone. `/execute` and `?raw=1`
never show them.

**What middleware gives activities (D33).** Everything middleware sets is
under a name a client can't send: a client's `_injected_*` and
`_auth_claims` are dropped before the job runs.

- A bearer middleware's claims mapper (by default, every claim of the
  token) gives each value as `_injected_<name>`: `_injected_sub`,
  `_injected_customer_tier`, and so on. The verified claims, whole, are
  `_auth_claims`.
- A bare name in the data (`user_id`, `roles`, `customer_tier`) is always
  what the client sent. So an activity, or a condition, that acts on the
  caller reads `_injected_<name>`:

  ```yaml
  condition:
    variable: _injected_customer_tier   # the token's claim, not the body's
    operator: "=="
    value: VIP
  ```

Up to the release before D33 (core 0.10, Python 9, .NET 8, Rust 7, Java 8,
`go/v1.8`), the mapper's values were also copied under their bare names,
and Python and .NET copied a few well-known claims (`user_id`,
`customer_tier`, `tenant_id`, `roles`, `email`). A body could send the same
names, so for a caller whose token lacked a claim, or an API key caller,
the body's value reached the activity as if the token had said it.

**Either credential.** With `auth: any` at the top of the blueprint, one
valid credential among the auth middlewares covering a path is enough:

```yaml
auth: any

middlewares:
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/checkout/*, /api/v1/account/*]
    excludes: [/api/v1/checkout/quote]
    config: {jwt_secret: "change-me"}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/checkout/*, /api/v1/partner/*]
    config: {api_keys: {partner-acme: "k-91be42"}}
```

| Path | Covered by | No credentials | Accepted |
|---|---|---|---|
| `/api/v1/checkout/orders` | JWT and API key | 401 | either |
| `/api/v1/checkout/quote` | API key (the JWT middleware excludes it) | 401 | an API key |
| `/api/v1/account/me` | JWT | 401 | a JWT |
| `/api/v1/catalog` | none | 200 | anyone |
| `/health` | none (never checked) | 200 | anyone |

- Each middleware's `includes` and `excludes` decide what it covers, as
  they always have; there's no second list.
- Under `any`, an auth middleware whose credential is missing lets the
  request on. A credential that is present but wrong (a bad signature, an
  expired token, an unknown key) is still refused.
- After the last auth middleware, the engine checks that someone
  authenticated: on a path an auth middleware covers, a request with no
  caller gets 401 `UserNotAuthenticated`, naming what the path accepts
  ("Authentication required: send an Authorization bearer token or an
  X-API-Key header"). A request with two credentials gets 400
  `BadRequestException`, as ambiguous. Both follow the auth middlewares'
  `exceptions`.
- With `all`, the default, every auth middleware covering a path must pass,
  as before.
- `allow_anonymous: true` on an auth middleware lets a request without its
  credential through on its paths. Where every auth middleware covering a
  path allows it, nothing is required there, and the audit shows
  `auth: null`.
- `RoleAuthorizationMiddleware` reads the roles of whichever auth
  middleware accepted the caller: the token's, or the API key's
  ([Roles](#roles)).

**A middleware registered in code** counts as auth when it's registered as
auth, with what a caller sends it (for the 401's message). It records the
caller it accepts under `auth` (and `client_id` or `user_id`), and lets a
request without its credential on:

| SDK | Register | Record the caller |
|---|---|---|
| Python | `engine.register_middleware("SessionAuth", SessionAuth, auth=True, credential="a session cookie")` | `request.state.auth = "session"` |
| .NET | `engine.RegisterCustomMiddleware("SessionAuth", factory, auth: true, credential: "a session cookie")` | `context.Items["auth"] = "session"` |
| Rust | `engine.register_custom_auth_middleware("SessionAuth", "a session cookie", factory)` | `c.set("auth", Value::String("session".into()))` |
| Go | `engine.RegisterCustomAuthMiddleware("SessionAuth", "a session cookie", factory)` | `c.Set("auth", "session")` |
| Java | `engine.addAuthMiddleware(new SessionAuth(), "a session cookie")` | `ctx.setAuth("session")` |

It records the caller's roles, for the role check, under `roles`: a list of
names (`request.state.roles`, `context.Items["roles"]`, `c.set("roles",
...)`, `c.Set("roles", []string{...})` or `ctx.setRoles(...)`).

**Upgrading.** The audit no longer sends `customer_tier`: list
`claim:customer_tier` in `fields` to get it back. Java's audit no longer
sends `auth_claims`, `response_data`, `workflow_name` or `status`. The
Python engine's (without the core) no longer sends a `timestamp`, nor
`client_ip` unless `fields` lists it.

### Roles

`RoleAuthorizationMiddleware` lets a caller through when it has one of
`required_roles` (decision D31). From core 0.8.0 and every SDK's release
with it: Python 7.0.0, .NET 6.0.0, Rust 5.0.0, Java 7.0.0 and `go/v1.6.0`.

**Where roles come from.** The auth middleware that accepted the caller
records its roles: a token's `roles` claim (else `role`), or the roles of
its API key. A caller someone authenticated has those roles and no others.

**Give an API key roles** in the map form, or in `OCTOPUS_API_KEYS`:

```yaml
middlewares:
  - name: ApiKeyAuthMiddleware
    config:
      api_keys:
        back-office: {key: "k-2c71d0", roles: [admin, ops]}
        checkout-web: "k-7f3a9c"   # no roles
  - name: RoleAuthorizationMiddleware
    includes: [/api/v1/admin/*]
    config:
      required_roles: [admin]
```

```sh
export OCTOPUS_API_KEYS="back-office=k-2c71d0:admin|ops, checkout-web=k-7f3a9c"
```

A role is a name without `,`, `:` or `|`. Roles match exactly.

**Look keys up in an activity** when they live in your own database. Name
the activity on the middleware entry, as an audit does:

```yaml
  - name: ApiKeyAuthMiddleware
    activity: VerifyApiKey
    config:
      header_name: X-API-Key
      cache_seconds: 60            # remember a found caller for a minute
```

- The middleware checks the keys in the blueprint (or `OCTOPUS_API_KEYS`)
  first, and asks the activity only about a key none of them matches.
- The activity gets `key_sha256` (the key's SHA-256 in lowercase hex),
  `header`, `route` and `method`, never the key itself: store hashes, and
  look the hash up.
- It answers `{client_id, roles}` for a known key, and nothing (or
  `{client_id: null}`) for an unknown one, which gets 401
  `InvalidApiKeyException`. It never sets `user_id`.
- If it fails, isn't registered, or answers without a `client_id`, the
  request gets 503 `ApiKeyLookupFailed` ("The API key couldn't be checked;
  try again later"), so clients retry and an outage doesn't pass for a wrong
  key. A missing activity is logged once. Its own error can be mapped by the
  middleware's `exceptions`, as a step's are (503 without a `code`):

  ```yaml
    - name: ApiKeyAuthMiddleware
      activity: VerifyApiKey
      exceptions:
        - exception: KeyExpired
          code: 401
          message: This key has expired; ask for a new one
  ```

- `cache_seconds` (0, no cache) remembers callers the activity found, at
  most 10 000, dropping the oldest. Unknown keys are never cached; rate
  limiting is what stops a client trying wrong keys.
- The call is never a job, a trace or a log line.

**The roles header** (`roles_header`, say `X-User-Roles`) counts only for a
request nobody authenticated, and only when the blueprint names it. Name it
behind a gateway that sets the header and strips the client's:

```yaml
  - name: RoleAuthorizationMiddleware
    config:
      required_roles: [admin]
      roles_header: X-User-Roles   # trusted: a gateway sets it
```

Up to the releases before D31's, every engine read `X-User-Roles` whenever
no token was verified, so a client, or a caller with an API key, could claim
any role by sending it. The visualizer sends `X-User-Roles` when a reviewer
approves a human step: that counts where the blueprint names `roles_header`,
or send the reviewer's token instead.

**The audit and activities.** `roles` is an audit field to list in `fields`
(it isn't in the default set), and activities get the roles as
`_injected_roles`.

## Masking

Fields named here are replaced with `mask_value` everywhere the engine records
or shows a job: the state `/execute` returns, stored jobs, step traces, history,
live events, the visualizer and error answers (D5). Activities still get the
real values, and so does the response of a declared `api:` route, so a login
route can return the token it issues.

```yaml
masking:
  fields: [password, card_number, access_token]
  mask_value: "****"

# Equivalent forms:
masking: [password, card_number]          # a plain list
redaction:
  fields: [password]
telemetry:
  mask_fields: [password]
  masking:
    fields: [card_number]
```

| Key | Default | Meaning |
|---|---|---|
| `fields` | — | The field names to hide, at any depth, case-insensitive. Alias: `mask_fields`. |
| `mask_value` | `********` | What a hidden value becomes. Alias: `mask`. |
| `enabled` | true | `false` turns this block off. |

`masking`, `telemetry.masking`, `telemetry.mask_fields` and `redaction` all add
to the same list. A step can have `masking` or `mask_fields` of its own: those
fields are hidden in every job of the workflow too, not only in that step.
When several blocks set `mask_value`, the engine reads them in the order
`masking`, `telemetry.masking`, `redaction`, and the last one wins; a block
that doesn't set one leaves it alone. A step's own `mask_value` (in its
`masking` block) is what that step's trace and live events show; every other
step's show the blueprint's.

Up to the release before D33 (core 0.10, Python 9, .NET 8, Rust 7, Java 8,
`go/v1.8`), a step's fields were hidden in the stored job, the timeline and
the visualizer but not in the live stream, where each step's events were
masked with its own fields alone: a field listed on one step showed in the
next step's events. The stored job also re-masked every trace with the
blueprint's `mask_value`, so a step's own never showed, and a step's
`masking` block without a `mask_value` reset the blueprint's to `********`.

## Persistence

Where the workflow's jobs are stored, and the Temporal connection for hybrid
mode. Without it, jobs are kept in memory.

```yaml
persistence:
  store: postgres
  dsn: "postgres://app@db:5432/octopus?sslmode=verify-full"
  pool_size: 10

# Redis, with retention:
persistence:
  store: redis
  url: redis://cache:6379
  prefix: "orders:jobs"
  retention:
    success_ttl_seconds: 3600
    failure_ttl_seconds: 604800

# Hybrid mode:
mode: hybrid
persistence:
  store: sqlite
  path: data/orders.db
  temporal:
    host: localhost:7233
    namespace: default
    task_queue: orders
```

| Key | Default | Meaning |
|---|---|---|
| `store` | memory | `postgres` (`postgresql`, `pgsql`), `mysql` (`mariadb`), `sqlserver` (`mssql`, `tsql`), `sqlite` (`sqlite3`), `redis` (`redis_cluster`), `duckdb` (`duck`, only in builds with the `duckdb` feature), or `inmemory`. Alias: `type`. |
| `dsn` | see below | The connection string. Aliases: `url`, `connection_string`. Without it, the store reads `POSTGRES_DSN`, `MYSQL_DSN`, `SQLSERVER_DSN` (or `MSSQL_DSN`) or `REDIS_URL` from the environment. TLS settings go in the DSN, such as Postgres's `sslmode` and `sslrootcert`. |
| `pool_size` | built-in default | Connections in the pool, for the SQL stores. |
| `path` | `data/octopus_state.sqlite` | For `sqlite` (also `sqlite_path`, `db_path`, or `SQLITE_PATH`). For `duckdb`: `data/octopus_traces.duckdb` (also `duckdb_path`, `db_path`, or `DUCKDB_PATH`). |
| `prefix` | `octopus:live` | For `redis`: the key prefix. |
| `retention` | | For `redis`: how long jobs are kept, in seconds: `success_ttl_seconds` (3600), `failure_ttl_seconds` (7 days), `running_ttl_seconds` (2 hours). |
| `temporal` | | `host`, `namespace` (`default`) and `task_queue`: background steps go to this Temporal server (D13). Needs a build with Temporal support. |

If the store can't be reached, or a SQL store has no DSN, the engine logs a
warning and keeps jobs in memory. A store the host sets in code wins over the
blueprint's: Python's `sqlite_path=` (and `redis_url=`, `duckdb_path=`), and
.NET's `EngineOptions.StorePath` (a SQLite file, which keeps waits too) from
12.0.0. Up to core 0.10 (Rust 7, Python 9) a blueprint registered after
it replaced it on the core, so jobs went to the blueprint's file; .NET was
already right. Python's own engine also ignored `sqlite_path=` (and
`redis_url=`, `duckdb_path=`) given without `store`, and kept jobs in memory.
The store is also where a repeated job ID is found after a restart; see
[Job IDs and repeats](#job-ids-and-repeats).

**Reading the store yourself.** With the core (Rust, .NET, and Python's
default engine), a SQLite or DuckDB store is written by the library compiled
into the core, not the one your language's driver uses. Two copies of SQLite
in one process don't see each other's file locks, which SQLite's
documentation warns can corrupt a database, and a Python test that queried
the store with `sqlite3` while the engine had it open ended with a bus error.
Read jobs through the engine (`get_execution_state`, the job lists and
routes), or open the file from another process (the `sqlite3` command line, a
job or a report that runs on its own).

From `octopus-core` 0.13.0 Python refuses it (decision D40): with the
core's store open, `sqlite3.connect` on that file, by any name, raises
`octopus_core.JobStoreInUse` instead of opening it. .NET can't check: don't
open the store with `Microsoft.Data.Sqlite` in the engine's process. Read the
jobs through `engine.StateStore` (`GetStateAsync`, `ListStatesAsync`), which
asks the core, or from another process.

From `octopus-core` 0.14.0 the store is let go of when the host is done with
it (decision D41): Python's app shutdown and `engine.close()`, or
`Engine::close_state_store` in Rust, close the SQLite connection, and the
file can be opened in the process again. The engine opens it again if it's
used.

From `octopus-core` 0.15.0 closing first waits, up to 10 seconds, for the
work a request left running in the background: a 202's job, an `async: true`
step, an async compensation, a `post-request` activity (decision D42).
Their writes land before the file is let go of, so they don't open it again.
A paused job's timer isn't waited for: when it fires, it opens the file.
`engine.close(wait=...)` and `Engine::close_state_store_within` take the
wait and say whether the work had finished.

## Refused keys

The core refuses these when the blueprint loads, so they can't be silently
ignored:

| Key | Use instead |
|---|---|
| `allowed_initiator_roles` (top) | An auth middleware, such as `RoleAuthorizationMiddleware`. |
| `dynamic_branching` (step) | `condition` with `then_steps` and `else_steps`. |
| `await_signal` together with `async` (step) | One or the other. |
| `await_signal` or `human_step` (step) given as a list or a number | A name, or the long form's map. |
| In `await_signal`'s long form: an unknown key, no `name`, a `source` other than `human` or `webhook`, a webhook wait without `verify`, `roles` or `allow_self` on a webhook wait, or `events`, `event_field`, `correlate` or `verify` on a person's wait (D24, from core 0.9.0; core 0.8.0 refused the long form outright) | The keys the [table](#waiting-for-a-signal) lists, on their kind of wait. |
| Two webhook waits with one name but different settings | One name per webhook wait: its URL names it. The same wait in two branches is fine. |
| `status_code` on a step without `settle`, `terminate` or `compensate` | Put it on the route, or on a `settle` or `compensate` step. |
| `status_code` outside 200–299 on a `settle` step | A code from 200 to 299; failures take theirs from `exceptions`. |
| `status_code` outside 400–599 on a `compensate` step (D34) | A code from 400 to 599: a rolled-back job is a failure. |
| An `operator` no engine knows, in a `condition` or a `conditions` group (D3) | One of the [operators](#operators). |
| A `jump_to` that names no step of its flow | The `id` of a step in the same flow: the workflow's steps, or the route's. |
| `condition`, `conditions`, `branching_step`, `then_steps` or `else_steps` on a `settle` step | The settle step inside a branch: `then_steps: [{id: stop, settle: true}]`. |
| `condition`, `conditions`, `branching_step`, `then_steps` or `else_steps` on an `await_signal` or `human_step` step (D24, from core 0.9.0; before, they were ignored) | The wait inside a branch: `then_steps: [{id: approve, await_signal: manager_approval}]`. |
| `auth` (top) other than `all` or `any` | `all` or `any`. |
| An API key map with an empty name or key, a key that isn't a string, or one key under two names | A name and its own key for each caller. |
| For an API key middleware without keys of its own, an `OCTOPUS_API_KEYS` entry without a name, an empty key, a key with `\|`, an empty role, a role holding `:`, a name given twice, or one key under two names (the message never shows a key) | `name=key` or `name=key:role1\|role2` pairs, separated by commas: a name and its own key for each caller. |
| An API key's roles that aren't a list of names, an empty role, or a role holding `,`, `:` or `\|`; an `api_keys` entry with a field other than `key` and `roles` | `{key: "...", roles: [admin, ops]}`. |
| `cache_seconds` on an API key middleware that isn't a whole number, 0 or more | A whole number of seconds; 0 for no cache. |
| An audit field that is unknown, arrives under the same name as another, or names a credential header (`Authorization`, `Cookie`, `Proxy-Authorization`, `X-API-Key`, or the auth middlewares' own headers) | A name from the list, `claim:`, `header:` or `query:`; each arriving once. An audit never records a credential. |

The last three (decision D29) are refused from core 0.6.0 and every SDK's
release with it: Python 5.0.0, .NET 4.0.0, Rust 3.0.0, Java 5.0.0 and
`go/v1.4.0`. Before that a settle step's condition and branches were
ignored, as the step settled first.

The `auth`, API key and audit field checks (decision D30) are made from
core 0.7.0 and every SDK's release with it: Python 6.0.0, .NET 5.0.0,
Rust 4.0.0, Java 6.0.0 and `go/v1.5.0`. Before that `auth` and `fields`
were ignored, and API keys could only be given as a list.

The unknown operator and `jump_to` checks are made from core 0.11.0 and
every SDK's release with it: Python 10.0.0, .NET 9.0.0, Rust 8.0.0, Java
9.0.0 and `go/v1.9.0`. Before that an unknown operator was false, so a typo
quietly took the other branch, and a `jump_to` to nowhere was ignored.

`OCTOPUS_API_KEYS` is read, and checked, and API keys' roles and
`cache_seconds` are checked (decision D31), from core 0.8.0 and every SDK's
release with it: Python 7.0.0, .NET 6.0.0, Rust 5.0.0, Java 7.0.0 and
`go/v1.6.0`. Before that an API key middleware without keys refused every
request, whatever the environment held, and an `api_keys` map's values had
to be keys.

The Python SDK refuses `allowed_initiator_roles` (and its alias
`allowed_roles`) from `octopus-live-wire` 2.0.0. Before that it accepted the
key and checked it only on `/execute`, against the roles the caller sent in
`X-User-Roles`, so it didn't restrict who could call.

Java (from 3.0.0) also refuses `await_signal` and `human_step`, wherever
the step is: it doesn't wait for signals yet (D24). So does the Python SDK
on its own engine, and on both engines from `octopus-live-wire` 3.0.0 to
7.0.0; from 8.0.0 it waits on the core. Before 3.0.0 both dropped the key,
so the job didn't wait and the steps after the wait ran without the signal.
The core, Go, Rust, .NET and Python on the core wait. .NET before 7.0.0
pauses the job but has no way to send the signal.

## Go and Java

The Rust, .NET and Python SDKs run on the core, and behave as this page says.
(The Python SDK falls back to its own engine on a platform without a core
wheel.) Go and Java have engines of their own.

**Go** passes the same conformance cases as the core, and reads the same keys,
with these differences:

- It reads the main key names and only some aliases. Use the main names.
- `api:` may also be a map with an `endpoints:` or `routes:` list, or a single
  route.
- It refuses `allowed_initiator_roles` too. `RoleAuthorizationMiddleware`
  replaces it, from `go/v1.1.0`.
- `store: sqlite` keeps jobs in a SQLite file from `go/v1.1.0`, with the same
  path keys and default; before that it kept them in memory.
- `loop.collect` works from `go/v1.2.0`; before that Go ignored the key and
  wrote nothing.
- A background step without `input` gets a masked field deeper in the data
  masked from `go/v1.3.0` (D25); up to `go/v1.2.0` only the top-level masked
  fields were left out.
- `BearerAuthAndClaimsMiddleware` honours `includes` and `token_header` from
  `go/v1.5.0`; up to `go/v1.4.0` it checked every path not excluded, in the
  `Authorization` header.
- `RoleAuthorizationMiddleware` reads the roles header only when the
  blueprint names `roles_header` and nobody authenticated, from `go/v1.6.0`
  (D31), as the other SDKs do from their D31 releases. Go keeps to v1, so
  this comes in a minor release: up to `go/v1.5.0` it read `X-User-Roles`
  whenever there were no verified claims.
- Waiting for a signal (D24) is as this page says from `go/v1.7.0`, also in
  a minor release: up to `go/v1.6.0` a paused request answered the route's
  code with the data so far, the long form of `await_signal` failed to
  parse, there were no webhook or lookup routes, and the signal route went
  by the tooling rule.

**Java** passes the conformance suite from 4.0.0 (2.3.0 failed 8 cases and
2.2.0 failed 11), but reads fewer keys. It ignores:

- `pivot` and `input` up to 3.0.0 (both work from 4.0.0; before, an async
  step got all the job's data, masked fields included);
- `rollback` and `trigger_compensation` (use `compensate`).

Also:

- `retry_policy` and `timeout_seconds` work from 2.3.0, as in the other
  SDKs (D17). Before 2.3.0 each activity ran once, and a step's own timeout
  was ignored.
- With no job or route named, the visualizer draws the first declared route
  that has steps from 4.0.0 (D18); up to 3.0.0 it drew the top-level steps.
- A compensation's output is merged into the job data from 4.0.0 (D4), with
  `compensation_mode: sync`. Up to 3.0.0 it was dropped.
- A middleware's `exceptions` entry answers a request the middleware
  refuses with its `code`, `message` and `headers` from 7.0.0, as in the
  other SDKs; a code or message the entry doesn't give keeps the error's
  own. Up to 6.0.0 only the entry's activity ran, and the client got the
  error's own code and message.
- `RedisCacheMiddleware` reads the query string from 6.0.0, so its `query`
  and `query:<name>` key strategies and `?no_cache` work. Up to 5.0.0 a
  request's query parameters never reached the middlewares.
- The response audit doesn't run for a request a middleware refused (nor in
  .NET); in the other SDKs it does, when it's listed before the middleware
  that refused.
- An `exceptions` entry matches an error's base classes from 4.0.0 (D14).
  Up to 3.0.0 only its own class name and its message.
- An async step's outcome, `ASYNC_COMPLETED` or `ASYNC_FAILED`, is recorded
  on the stored job from 4.0.0 (D7). Up to 3.0.0 the step stayed
  `ASYNC_DISPATCHED`.
- Masked fields are hidden everywhere from 4.0.0 (D5). Up to 3.0.0 only the
  step traces were masked: the stored job, history, visualizer, events and
  the returned state had the real values.
- `dynamic_branching` is ignored, not refused.
- It refuses `allowed_initiator_roles` too (from 2.0.0), and `store: sqlite`,
  since it has no SQLite store.
- It refuses `await_signal` and `human_step` (from 3.0.0), since it doesn't
  wait for signals yet. 2.3.0 and earlier ignored them, so the job went on
  without waiting.
- Conditions follow the shared language from 2.2.0: `rule:` with `and`, `or`,
  `not` and parentheses, a rule that doesn't parse refused at load, the long
  operator names such as `greater_than`, `conditions` groups, step-level
  `then` and `else`, and condition traces (D20). Before 2.2.0 a `rule:` without
  exactly one `==` or `!=` was always true, `then` and `else` were ignored, and
  conditions weren't traced.
- A loop's `continue_on_error` and `collect` work from 2.1.0. 2.0.0 ignored
  both, and a failed loop item escaped the job: it wasn't saved as `FAILED`,
  and neither `exceptions` nor the rollback ran.
- Temporal, the JDBC drivers and Jedis are optional dependencies: the
  application adds the ones its `persistence` names, or the blueprint fails to
  load saying which to add.

The README's
[differences between the SDKs](../README.md#differences-between-the-sdks)
covers differences outside blueprints, such as job IDs and routes.
