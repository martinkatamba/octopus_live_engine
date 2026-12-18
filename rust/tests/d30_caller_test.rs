//! D30: who called, and how. The caller in the audit and in activities, and
//! `auth: any`, through this crate's HTTP stack.

use std::sync::{Arc, Mutex};

use octopus_live_engine::crypto::{base64url_encode, hmac_sha256};
use octopus_live_engine::{
    vmap, HttpContext, HttpRequest, HttpResponse, OctopusLiveEngine, Router, Value, ValueMap,
};

const SECRET: &str = "change-me";

fn token(claims: ValueMap) -> String {
    let hdr = Value::Object(vmap! { "alg" => "HS256", "typ" => "JWT" }).to_json_string();
    let payload = Value::Object(claims).to_json_string();
    let input = format!(
        "{}.{}",
        base64url_encode(hdr.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let sig = hmac_sha256(SECRET.as_bytes(), input.as_bytes());
    format!("Bearer {}.{}", input, base64url_encode(&sig))
}

/// The blueprint in decisions.md, D30 "Either credential", with an audit
/// first so it sees refused requests too.
fn blueprint(auth: &str, audit_fields: &str) -> String {
    format!(
        r#"
workflow_name: checkout
version: "1.0.0"
{auth}
middlewares:
  - name: ResponseAuditMiddleware
    activity: Audit
{audit_fields}
  - name: BearerAuthAndClaimsMiddleware
    includes: [/api/v1/checkout/*, /api/v1/account/*]
    excludes: [/api/v1/checkout/quote]
    config: {{jwt_secret: {SECRET}}}
  - name: ApiKeyAuthMiddleware
    includes: [/api/v1/checkout/*, /api/v1/partner/*]
    config: {{api_keys: {{partner-acme: k-91be42}}}}
api:
  - route: /api/v1/checkout/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/checkout/quote
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/catalog
    method: GET
    steps:
      - id: who
        activity: Who
        is_output: true
"#
    )
}

struct App {
    router: Router,
    audits: Arc<Mutex<Vec<ValueMap>>>,
    /// What the `Who` activity got.
    inputs: Arc<Mutex<Vec<ValueMap>>>,
}

impl App {
    fn new(yaml: &str) -> Self {
        Self::with(yaml, |_| {})
    }

    fn with(yaml: &str, setup: impl FnOnce(&mut OctopusLiveEngine)) -> Self {
        let mut engine = OctopusLiveEngine::new("");
        let audits = Arc::new(Mutex::new(Vec::new()));
        let seen = audits.clone();
        engine.register_activity(
            "Audit",
            move |input: &ValueMap| -> Result<ValueMap, String> {
                seen.lock().unwrap().push(input.clone());
                Ok(ValueMap::new())
            },
        );
        let inputs = Arc::new(Mutex::new(Vec::new()));
        let got = inputs.clone();
        engine.register_activity("Who", move |input: &ValueMap| -> Result<ValueMap, String> {
            got.lock().unwrap().push(input.clone());
            let mut out = ValueMap::new();
            for k in ["_injected_auth", "_injected_client_id", "client_id", "auth"] {
                out.insert(k.into(), input.get(k).cloned().unwrap_or(Value::Null));
            }
            Ok(out)
        });
        setup(&mut engine);
        engine.register_blueprint_yaml(yaml).unwrap();
        let mut router = Router::new();
        engine.mount_routes(&mut router);
        App {
            router,
            audits,
            inputs,
        }
    }

    fn call(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> HttpResponse {
        let mut req = HttpRequest::new(method, path).with_body(r#"{"client_id": "from-body"}"#);
        req = req.with_header("Content-Type", "application/json");
        for (k, v) in headers {
            req = req.with_header(k, v);
        }
        self.router.serve_http(req)
    }

    fn last_audit(&self) -> ValueMap {
        self.audits.lock().unwrap().last().cloned().unwrap()
    }
}

fn json(w: &HttpResponse) -> ValueMap {
    octopus_live_engine::json::parse(std::str::from_utf8(&w.body).unwrap())
        .unwrap()
        .as_object()
        .unwrap()
        .clone()
}

#[test]
fn the_audit_records_an_api_key_callers_name_and_the_job() {
    let app = App::new(&blueprint("", ""));
    let w = app.call(
        "POST",
        "/api/v1/checkout/orders",
        &[
            ("X-API-Key", "k-91be42"),
            ("Authorization", &token(vmap! {"sub" => "u-1"})),
        ],
    );
    assert_eq!(w.code, 200, "{}", String::from_utf8_lossy(&w.body));
    let audit = app.last_audit();
    let mut keys: Vec<&str> = audit.keys().map(|k| k.as_str()).collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "auth",
            "client_id",
            "duration_ms",
            "job_id",
            "method",
            "route",
            "status_code",
            "user_id"
        ]
    );
    // Under `all` both ran; the API key middleware came last.
    assert_eq!(audit["auth"], Value::String("api_key".into()));
    assert_eq!(audit["client_id"], Value::String("partner-acme".into()));
    assert_eq!(audit["user_id"], Value::String("u-1".into()));
    let job_id = w.headers.get("X-Job-ID").cloned().unwrap();
    assert_eq!(audit["job_id"], Value::String(job_id));
}

#[test]
fn the_audit_records_a_jwt_callers_user_id() {
    // Found reading the code: this host never filled the audit's `user_id`.
    let app = App::new(&blueprint("auth: any", ""));
    let jwt = token(vmap! {"sub" => "u-1", "user_id" => "u-42", "customer_tier" => "GOLD"});
    let w = app.call(
        "POST",
        "/api/v1/checkout/orders",
        &[("Authorization", &jwt)],
    );
    assert_eq!(w.code, 200, "{}", String::from_utf8_lossy(&w.body));
    let audit = app.last_audit();
    assert_eq!(audit["auth"], Value::String("jwt".into()));
    assert_eq!(audit["user_id"], Value::String("u-42".into()));
    assert_eq!(audit["client_id"], Value::Null);
    assert!(!audit.contains_key("customer_tier"));
}

#[test]
fn audit_fields_declare_the_payload() {
    let app = App::new(&blueprint(
        "auth: any",
        "    config:\n      fields: [route, status_code, client_id, \"claim:customer_tier\", \"header:X-Request-ID\", \"query:channel\"]",
    ));
    let jwt = token(vmap! {"sub" => "u-1", "customer_tier" => "GOLD"});
    app.call(
        "POST",
        "/api/v1/checkout/orders?channel=web",
        &[("Authorization", &jwt), ("X-Request-ID", "r-9")],
    );
    let audit = app.last_audit();
    assert_eq!(audit.len(), 6);
    assert_eq!(audit["customer_tier"], Value::String("GOLD".into()));
    assert_eq!(audit["X-Request-ID"], Value::String("r-9".into()));
    assert_eq!(audit["channel"], Value::String("web".into()));
    assert_eq!(audit["client_id"], Value::Null);
}

#[test]
fn auth_any_takes_either_credential() {
    let app = App::new(&blueprint("auth: any", ""));
    let jwt = token(vmap! {"sub" => "u-1"});
    let key = ("X-API-Key", "k-91be42");

    let w = app.call("POST", "/api/v1/checkout/orders", &[]);
    assert_eq!(w.code, 401);
    assert_eq!(
        json(&w)["detail"],
        Value::String(
            "Authentication required: send an Authorization bearer token or an X-API-Key header"
                .into()
        )
    );
    // The audit sees the refusal, with no caller.
    assert_eq!(app.last_audit()["status_code"], Value::Int(401));
    assert_eq!(app.last_audit()["auth"], Value::Null);

    let w = app.call("POST", "/api/v1/checkout/orders", &[key]);
    assert_eq!(w.code, 200);
    // Activities get the caller as `_injected_*` only.
    let body = json(&w);
    assert_eq!(body["_injected_auth"], Value::String("api_key".into()));
    assert_eq!(
        body["_injected_client_id"],
        Value::String("partner-acme".into())
    );
    assert_eq!(body["client_id"], Value::String("from-body".into()));
    assert_eq!(body["auth"], Value::Null);

    let w = app.call(
        "POST",
        "/api/v1/checkout/orders",
        &[("Authorization", &jwt)],
    );
    assert_eq!(w.code, 200);
    assert_eq!(json(&w)["_injected_auth"], Value::String("jwt".into()));

    let both = app.call(
        "POST",
        "/api/v1/checkout/orders",
        &[("Authorization", &jwt), key],
    );
    assert_eq!(both.code, 400);

    let w = app.call("POST", "/api/v1/checkout/quote", &[("Authorization", &jwt)]);
    assert_eq!(w.code, 401);
    assert_eq!(
        json(&w)["detail"],
        Value::String("Authentication required: send an X-API-Key header".into())
    );
    assert_eq!(app.call("POST", "/api/v1/checkout/quote", &[key]).code, 200);
    assert_eq!(app.call("GET", "/api/v1/catalog", &[]).code, 200);
    assert_eq!(app.call("GET", "/health", &[]).code, 200);
    let wrong = app.call("POST", "/api/v1/checkout/orders", &[("X-API-Key", "nope")]);
    assert_eq!(wrong.code, 401);
}

#[test]
fn execute_gives_activities_the_caller_too() {
    let app = App::new(&blueprint("auth: any", "").replace(
        "  - name: ApiKeyAuthMiddleware\n    includes: [/api/v1/checkout/*, /api/v1/partner/*]\n",
        "  - name: ApiKeyAuthMiddleware\n",
    ).replace("api:\n", "steps:\n  - id: who\n    activity: Who\n    is_output: true\napi:\n"));
    let w = app.call(
        "POST",
        "/api/v1.0.0/checkout/execute",
        &[("X-API-Key", "k-91be42")],
    );
    assert_eq!(w.code, 200, "{}", String::from_utf8_lossy(&w.body));
    let input = app.inputs.lock().unwrap().last().cloned().unwrap();
    assert_eq!(input["_injected_auth"], Value::String("api_key".into()));
    assert_eq!(
        input["_injected_client_id"],
        Value::String("partner-acme".into())
    );
    assert_eq!(input["client_id"], Value::String("from-body".into()));
    // The answer is the job's data, which never shows injected values.
    assert!(!json(&w).contains_key("_injected_auth"));
}

#[test]
fn a_custom_middleware_registered_as_auth_takes_part() {
    let yaml = r#"
workflow_name: session
version: "1.0.0"
auth: any
middlewares:
  - name: SessionAuth
api:
  - route: /api/v1/me
    method: GET
    steps:
      - id: who
        activity: Who
        is_output: true
"#;
    let app = App::with(yaml, |engine| {
        engine.register_custom_auth_middleware("SessionAuth", "a session cookie", |_, _, _| {
            Arc::new(|c: &mut HttpContext| {
                if c.get_header("Cookie") == "session=s-1" {
                    c.set("auth", Value::String("session".into()));
                    c.set("user_id", Value::String("u-7".into()));
                }
                c.next();
            })
        });
    });
    let w = app.call("GET", "/api/v1/me", &[]);
    assert_eq!(w.code, 401);
    assert_eq!(
        json(&w)["detail"],
        Value::String("Authentication required: send a session cookie".into())
    );
    let w = app.call("GET", "/api/v1/me", &[("Cookie", "session=s-1")]);
    assert_eq!(w.code, 200);
    assert_eq!(json(&w)["_injected_auth"], Value::String("session".into()));
}
