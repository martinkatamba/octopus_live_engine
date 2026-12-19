//! API keys from `OCTOPUS_API_KEYS`, when the blueprint gives none (after
//! D30). One test, in its own file, because it sets the process environment.

use octopus_live_engine::{HttpRequest, OctopusLiveEngine, Router, Value, ValueMap};

const BLUEPRINT: &str = r#"
workflow_name: partners
version: "1.0.0"
middlewares:
  - name: ApiKeyAuthMiddleware
    {config}
api:
  - route: /api/v1/partner/orders
    method: POST
    steps:
      - id: who
        activity: Who
        is_output: true
"#;

fn engine(config: &str) -> Result<Router, String> {
    let mut engine = OctopusLiveEngine::new("");
    engine.register_activity("Who", |input: &ValueMap| -> Result<ValueMap, String> {
        let mut out = ValueMap::new();
        for k in ["_injected_auth", "_injected_client_id"] {
            out.insert(k.into(), input.get(k).cloned().unwrap_or(Value::Null));
        }
        Ok(out)
    });
    engine
        .register_blueprint_yaml(&BLUEPRINT.replace("{config}", config))
        .map_err(|e| e.to_string())?;
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    Ok(router)
}

fn call(router: &Router, key: Option<&str>) -> (u16, String) {
    let mut req = HttpRequest::new("POST", "/api/v1/partner/orders").with_body("{}");
    if let Some(k) = key {
        req = req.with_header("X-API-Key", k);
    }
    let w = router.serve_http(req);
    (w.code, w.body_string())
}

#[test]
fn api_keys_come_from_the_environment_when_the_blueprint_gives_none() {
    std::env::set_var(
        "OCTOPUS_API_KEYS",
        "partner-acme=k-91be42, checkout-web=k-7f3a9c==",
    );

    // No keys in the blueprint: the environment's, each known by its name.
    let router = engine("excludes: [/health]").unwrap();
    let (code, body) = call(&router, Some("k-7f3a9c=="));
    assert_eq!(code, 200, "{}", body);
    assert!(
        body.contains(r#""_injected_client_id":"checkout-web""#),
        "{}",
        body
    );
    assert!(body.contains(r#""_injected_auth":"api_key""#), "{}", body);
    assert_eq!(call(&router, Some("k-nope")).0, 401);
    assert_eq!(call(&router, None).0, 401);

    // Keys in the blueprint win.
    let router = engine("config: {api_keys: {own: k-own}}").unwrap();
    assert_eq!(call(&router, Some("k-own")).0, 200);
    assert_eq!(call(&router, Some("k-91be42")).0, 401);

    // A bad variable is refused at load, without showing a key.
    std::env::set_var("OCTOPUS_API_KEYS", "partner-acme=k-91be42,k-7f3a9c");
    let err = engine("excludes: [/health]")
        .err()
        .expect("refused at load");
    assert!(
        err.contains("OCTOPUS_API_KEYS: entry 2 has no name"),
        "{}",
        err
    );
    assert!(
        !err.contains("k-7f3a9c") && !err.contains("k-91be42"),
        "{}",
        err
    );
    // ... but not when the blueprint gives its own keys.
    assert!(engine("config: {api_keys: [k-own]}").is_ok());

    // Unset: no keys, as before.
    std::env::remove_var("OCTOPUS_API_KEYS");
    let router = engine("excludes: [/health]").unwrap();
    assert_eq!(call(&router, Some("k-91be42")).0, 401);
}
