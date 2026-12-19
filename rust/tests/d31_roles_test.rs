//! D31: roles for API keys, keys a lookup activity finds, and no roles a
//! client sets itself, through the routes.

use std::sync::{Arc, Mutex};

use octopus_live_engine::{HttpRequest, OctopusLiveEngine, Router, Value, ValueMap};

const BLUEPRINT: &str = r#"
workflow_name: partners
version: "1.0.0"
middlewares:
  - name: ApiKeyAuthMiddleware
    {activity}
    config:
      header_name: X-API-Key
      api_keys:
        back-office: {key: k-2c71d0, roles: [admin]}
        web: k-7f3a9c
  - name: RoleAuthorizationMiddleware
    includes: [/api/v1/partner/admin]
    config:
      required_roles: [admin]
api:
  - route: /api/v1/partner/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
  - route: /api/v1/partner/admin
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"#;

/// SHA-256 of `k-91be42`, the key only the lookup activity knows.
const ACME_SHA256: &str = "b041aded2e94e0bd26e82e6c42c73fd304351bb25b2e981e3105ecba86a56439";

fn engine(activity: &str, lookups: Arc<Mutex<Vec<ValueMap>>>) -> Router {
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity("Who", |input: &ValueMap| -> Result<ValueMap, String> {
        let mut out = ValueMap::new();
        for k in ["_injected_auth", "_injected_client_id", "_injected_roles"] {
            out.insert(k.into(), input.get(k).cloned().unwrap_or(Value::Null));
        }
        Ok(out)
    });
    engine.register_activity(
        "VerifyApiKey",
        move |input: &ValueMap| -> Result<ValueMap, String> {
            lookups.lock().unwrap().push(input.clone());
            let mut out = ValueMap::new();
            if input.get("key_sha256").and_then(|v| v.as_str()) == Some(ACME_SHA256) {
                out.insert("client_id".into(), Value::from("partner-acme"));
                out.insert("roles".into(), Value::Array(vec![Value::from("admin")]));
            }
            Ok(out)
        },
    );
    engine
        .register_blueprint_yaml(&BLUEPRINT.replace("{activity}", activity))
        .unwrap();
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    router
}

fn call(router: &Router, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let mut req = HttpRequest::new("POST", path).with_body(r#"{"roles":"from-body"}"#);
    for (k, v) in headers {
        req = req.with_header(k, v);
    }
    let w = router.serve_http(req);
    (w.code, w.body_string())
}

#[test]
fn a_named_keys_roles_pass_the_role_check_and_reach_activities() {
    let router = engine("", Arc::default());
    let (code, body) = call(
        &router,
        "/api/v1/partner/admin",
        &[("X-API-Key", "k-2c71d0")],
    );
    assert_eq!(code, 200, "{}", body);
    assert!(
        body.contains(r#""_injected_client_id":"back-office""#),
        "{}",
        body
    );
    assert!(body.contains(r#""_injected_roles":["admin"]"#), "{}", body);

    // A key without roles is refused, whatever header it sends.
    let headers = [("X-API-Key", "k-7f3a9c"), ("X-User-Roles", "admin")];
    assert_eq!(call(&router, "/api/v1/partner/admin", &headers).0, 403);
    let (code, body) = call(&router, "/api/v1/partner/orders", &headers);
    assert_eq!(code, 200, "{}", body);
    assert!(body.contains(r#""_injected_roles":[]"#), "{}", body);
}

#[test]
fn a_lookup_activity_finds_keys_no_static_key_matches() {
    let lookups: Arc<Mutex<Vec<ValueMap>>> = Arc::default();
    let router = engine("activity: VerifyApiKey", lookups.clone());
    let (code, body) = call(
        &router,
        "/api/v1/partner/admin",
        &[("X-API-Key", "k-91be42")],
    );
    assert_eq!(code, 200, "{}", body);
    assert!(
        body.contains(r#""_injected_client_id":"partner-acme""#),
        "{}",
        body
    );
    assert!(body.contains(r#""_injected_roles":["admin"]"#), "{}", body);
    {
        let seen = lookups.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].get("route").and_then(|v| v.as_str()),
            Some("/api/v1/partner/admin")
        );
        assert!(!format!("{:?}", seen[0]).contains("k-91be42"));
    }

    // Static keys first, without asking; an unknown key is a wrong key.
    assert_eq!(
        call(
            &router,
            "/api/v1/partner/orders",
            &[("X-API-Key", "k-7f3a9c")]
        )
        .0,
        200
    );
    assert_eq!(lookups.lock().unwrap().len(), 1);
    let (code, body) = call(
        &router,
        "/api/v1/partner/orders",
        &[("X-API-Key", "k-nope")],
    );
    assert_eq!(code, 401, "{}", body);
    assert!(body.contains("InvalidApiKeyException"), "{}", body);
}
