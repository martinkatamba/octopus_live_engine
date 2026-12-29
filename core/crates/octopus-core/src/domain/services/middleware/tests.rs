//! The built-in middleware's decisions, without any HTTP framework.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use super::*;
use crate::adapters::outbound::CallableActivityExecutor;
use crate::crypto::{base64url_encode, hmac_sha256};
use crate::domain::models::MiddlewareExceptionConfig;
use crate::domain::ports::IActivityExecutor;
use crate::json::{parse, Value, ValueMap};

/// An owned request a test can lend out as [`RequestMeta`].
#[derive(Default)]
struct Req {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    query: BTreeMap<String, Vec<String>>,
    body: Vec<u8>,
    context: ValueMap,
}

impl Req {
    fn new(method: &str, path: &str) -> Self {
        Req {
            method: method.into(),
            path: path.into(),
            ..Default::default()
        }
    }

    fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.insert(k.into(), v.into());
        self
    }

    fn body(mut self, b: &str) -> Self {
        self.body = b.as_bytes().to_vec();
        self
    }

    fn meta(&self) -> RequestMeta<'_> {
        RequestMeta {
            method: &self.method,
            path: &self.path,
            headers: &self.headers,
            query: &self.query,
            client_ip: "10.0.0.7",
            body: &self.body,
            context: &self.context,
        }
    }
}

fn status(d: &Decision) -> Option<u16> {
    d.respond.as_ref().map(|r| r.status)
}

fn body(d: &Decision) -> ValueMap {
    let text = std::str::from_utf8(&d.respond.as_ref().unwrap().body).unwrap();
    parse(text).unwrap().as_object().unwrap().clone()
}

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.as_object()
        .and_then(|m| m.get(key))
        .unwrap_or(&Value::Null)
}

#[test]
fn rate_limit_counts_per_client_and_answers_429() {
    let mw = RateLimitMiddleware::new(2, 60, "", HashMap::new(), vec![], vec![], None);
    let req = Req::new("GET", "/api/x");
    let first = mw.before(&req.meta());
    assert!(first.is_next());
    assert_eq!(first.headers["X-RateLimit-Remaining"], "1");
    assert!(mw.before(&req.meta()).is_next());
    let third = mw.before(&req.meta());
    assert_eq!(status(&third), Some(429));
    assert_eq!(third.headers["X-RateLimit-Remaining"], "0");
    assert!(third.headers.contains_key("Retry-After"));
    assert_eq!(
        body(&third)["error"],
        Value::String("RateLimitExceeded".into())
    );
}

#[test]
fn exception_override_changes_the_answer_and_runs_its_activity() {
    let executor = CallableActivityExecutor::new();
    let seen = Arc::new(Mutex::new(ValueMap::new()));
    let seen2 = seen.clone();
    executor.register_activity(
        "OnBadKey",
        Arc::new(move |input: &ValueMap| {
            *seen2.lock().unwrap() = input.clone();
            let mut out = ValueMap::new();
            out.insert("ticket".into(), Value::String("T-1".into()));
            Ok(out)
        }),
    );
    let exceptions = vec![MiddlewareExceptionConfig {
        exception: "InvalidApiKeyException".into(),
        code: 403,
        message: "Go away".into(),
        activity: "OnBadKey".into(),
        headers: BTreeMap::from([("X-Why".to_string(), "key".to_string())]),
        ..Default::default()
    }];
    let exec: Arc<dyn IActivityExecutor> = executor;
    let mw = ApiKeyAuthMiddleware::new(vec!["k1".into()], vec![], exceptions, Some(exec), None);

    assert!(mw
        .before(&Req::new("GET", "/a").header("x-api-key", "k1").meta())
        .is_next());
    let d = mw.before(&Req::new("GET", "/a").header("X-API-Key", "nope").meta());
    assert_eq!(status(&d), Some(403));
    assert_eq!(d.headers["X-Why"], "key");
    let b = body(&d);
    assert_eq!(b["detail"], Value::String("Go away".into()));
    assert_eq!(*field(&b["details"], "ticket"), Value::String("T-1".into()));
    assert_eq!(
        seen.lock().unwrap()["client_ip"],
        Value::String("10.0.0.7".into())
    );
}

#[test]
fn excluded_paths_are_not_checked() {
    let mw = ApiKeyAuthMiddleware::new(
        vec!["k1".into()],
        vec!["/health".into()],
        vec![],
        None,
        None,
    );
    assert!(mw.before(&Req::new("GET", "/health").meta()).is_next());
    assert_eq!(
        status(&mw.before(&Req::new("GET", "/api").meta())),
        Some(401)
    );
}

#[test]
fn bearer_tokens_put_their_claims_on_the_request() {
    let secret = "s3cret";
    let head = base64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims = base64url_encode(br#"{"sub":"u-1","customer_tier":"GOLD"}"#);
    let sig = base64url_encode(&hmac_sha256(
        secret.as_bytes(),
        format!("{}.{}", head, claims).as_bytes(),
    ));
    let token = format!("{}.{}.{}", head, claims, sig);
    let validator: TokenValidatorFunc = Arc::new(move |t: &str| verify_hs256_jwt(t, secret));
    let mw = BearerAuthAndClaimsMiddleware::new(Some(validator), None, vec![], vec![], None, None);

    let ok = mw.before(
        &Req::new("GET", "/me")
            .header("Authorization", &format!("Bearer {}", token))
            .meta(),
    );
    assert!(ok.is_next());
    assert_eq!(
        *field(&ok.context["auth_claims"], "sub"),
        Value::String("u-1".into())
    );
    assert_eq!(
        status(&mw.before(&Req::new("GET", "/me").meta())),
        Some(401)
    );
    let forged = format!("{}.{}.{}", head, claims, base64url_encode(b"wrong"));
    let bad = mw.before(
        &Req::new("GET", "/me")
            .header("Authorization", &format!("Bearer {}", forged))
            .meta(),
    );
    assert_eq!(status(&bad), Some(401));
}

#[test]
fn payload_validation_checks_size_json_and_required_fields() {
    let mw = PayloadValidationMiddleware::new(
        20,
        vec![],
        vec!["amount".into()],
        HashMap::new(),
        vec![],
        vec![],
        vec![],
        None,
        None,
    );
    let post = |b: &str| {
        mw.before(
            &Req::new("POST", "/pay")
                .header("Content-Type", "application/json")
                .body(b)
                .meta(),
        )
    };
    assert!(post(r#"{"amount": 5}"#).is_next());
    assert_eq!(status(&post(r#"{"amount": ""}"#)), Some(400));
    assert_eq!(status(&post(r#"{"amount": 5"#)), Some(400));
    assert_eq!(
        status(&post(r#"{"amount": 5, "note": "too long"}"#)),
        Some(413)
    );
    assert!(mw.before(&Req::new("GET", "/pay").meta()).is_next());
}

#[test]
fn ip_filter_blocks_before_allowing() {
    let mw = IpWhitelistMiddleware::new(
        vec!["10.0.0.0/8".into()],
        vec!["10.0.0.7".into()],
        None,
        vec![],
        vec![],
        None,
        None,
    );
    let d = mw.before(&Req::new("GET", "/x").meta());
    assert_eq!(status(&d), Some(403));
    assert_eq!(body(&d)["error"], Value::String("IpAccessDenied".into()));
}

#[test]
fn cache_stores_after_a_miss_and_answers_the_next_request() {
    // Nothing listens on port 1, so the in-process fallback is used.
    let mw = RedisCacheMiddleware::new(
        60,
        vec![],
        vec![],
        vec![],
        vec![],
        "",
        "",
        true,
        "127.0.0.1:1",
    );
    let mut req = Req::new("GET", "/items");
    let miss = mw.before(&req.meta());
    assert!(miss.is_next());
    assert_eq!(miss.headers["X-Cache"], "MISS");
    req.context = miss.context;
    let resp = ResponseMeta {
        status: 200,
        body: br#"{"items":[]}"#,
        duration_ms: 1.0,
    };
    mw.after(&req.meta(), &resp);

    let hit = mw.before(&Req::new("GET", "/items").meta());
    assert_eq!(hit.headers["X-Cache"], "HIT");
    assert_eq!(hit.respond.unwrap().body, br#"{"items":[]}"#.to_vec());
    let bypass = mw.before(
        &Req::new("GET", "/items")
            .header("Cache-Control", "no-cache")
            .meta(),
    );
    assert!(bypass.is_next());
    assert_eq!(bypass.headers["X-Cache"], "BYPASS");
}

#[test]
fn audit_runs_after_the_response() {
    let executor = CallableActivityExecutor::new();
    let seen = Arc::new(Mutex::new(ValueMap::new()));
    let seen2 = seen.clone();
    executor.register_activity(
        "Audit",
        Arc::new(move |input: &ValueMap| {
            *seen2.lock().unwrap() = input.clone();
            Ok(ValueMap::new())
        }),
    );
    let exec: Arc<dyn IActivityExecutor> = executor;
    let mw = ResponseAuditMiddleware::new("Audit", false, vec![], Some(exec), None);
    let mut req = Req::new("POST", "/orders");
    req.context
        .insert("job_id".into(), Value::String("j-1".into()));
    assert!(mw.before(&req.meta()).is_next());
    mw.after(
        &req.meta(),
        &ResponseMeta {
            status: 201,
            body: b"",
            duration_ms: 2.5,
        },
    );
    let got = seen.lock().unwrap();
    assert_eq!(got["status_code"], Value::Int(201));
    assert_eq!(got["job_id"], Value::String("j-1".into()));
    assert_eq!(got["route"], Value::String("/orders".into()));
}

#[test]
fn a_post_request_entry_records_only_the_paths_it_includes() {
    // The .NET tutorial's D16: `includes` on a post-request entry was ignored.
    let executor = CallableActivityExecutor::new();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen2 = seen.clone();
    executor.register_activity(
        "Meter",
        Arc::new(move |input: &ValueMap| {
            let route = input.get("route").and_then(|v| v.as_str()).unwrap_or("");
            seen2.lock().unwrap().push(route.to_string());
            Ok(ValueMap::new())
        }),
    );
    let cfg = crate::domain::models::MiddlewareConfig {
        name: "MeterPartnerUsage".into(),
        r#type: "post-request".into(),
        activity: "Meter".into(),
        includes: vec!["/api/v1/orders*".into()],
        ..Default::default()
    };
    let exec: Arc<dyn IActivityExecutor> = executor;
    let mw = build_middleware(&cfg, Some(exec), None).expect("a post-request entry");
    let resp = ResponseMeta {
        status: 200,
        body: b"",
        duration_ms: 1.0,
    };
    for path in ["/api/v1/orders/7", "/api/v1/catalog"] {
        let req = Req::new("GET", path);
        mw.after(&req.meta(), &resp);
    }
    assert_eq!(*seen.lock().unwrap(), vec!["/api/v1/orders/7".to_string()]);
}

#[test]
fn the_factory_knows_the_built_in_names() {
    let cfg = |name: &str| crate::domain::models::MiddlewareConfig {
        name: name.into(),
        ..Default::default()
    };
    for name in [
        "rate_limit",
        "ApiKeyAuth",
        "jwt-auth",
        "CorrelationId",
        "cache",
        "validation",
        "ip_filter",
    ] {
        assert!(
            build_middleware(&cfg(name), None, None).is_some(),
            "{}",
            name
        );
    }
    assert!(build_middleware(&cfg("NoSuchThing"), None, None).is_none());
}

fn built(name: &str, config: ValueMap) -> Arc<dyn Middleware> {
    let cfg = crate::domain::models::MiddlewareConfig {
        name: name.to_string(),
        config,
        ..Default::default()
    };
    build_middleware(&cfg, None, None).expect("a built-in")
}

#[test]
fn role_authorization_reads_claims_then_a_header_the_blueprint_names() {
    // D31: the header counts only when the blueprint sets `roles_header`.
    let mw = built(
        "RoleAuthorizationMiddleware",
        crate::vmap! {
            "required_roles" => vec!["admin", "ops"],
            "roles_header" => "X-User-Roles",
        },
    );
    assert!(mw
        .before(
            &Req::new("GET", "/x")
                .header("X-User-Roles", "guest, ops")
                .meta()
        )
        .is_next());
    let denied = mw.before(&Req::new("GET", "/x").header("X-User-Roles", "guest").meta());
    assert_eq!(status(&denied), Some(403));
    assert_eq!(body(&denied)["error"], Value::from("UserNotAuthorized"));
    assert_eq!(
        body(&denied)["detail"],
        Value::from("User lacks required role(s): ['admin', 'ops']")
    );

    // A verified token's roles win over a header the caller could set.
    let mut req = Req::new("GET", "/x").header("X-User-Roles", "admin");
    req.context.insert(
        "auth_claims".into(),
        Value::Object(crate::vmap! { "role" => "guest" }),
    );
    assert_eq!(status(&mw.before(&req.meta())), Some(403));
}

#[test]
fn payload_validation_limits_bodies_to_10_mb_unless_told_otherwise() {
    let mw = built("PayloadValidationMiddleware", ValueMap::new());
    let big = "x".repeat(super::factory::DEFAULT_MAX_BODY_BYTES as usize + 1);
    assert_eq!(
        status(&mw.before(&Req::new("POST", "/x").body(&big).meta())),
        Some(413)
    );

    let strict = built(
        "PayloadValidationMiddleware",
        crate::vmap! { "require_json_body" => true },
    );
    let plain = Req::new("POST", "/x")
        .header("Content-Type", "text/plain")
        .body("hello");
    assert_eq!(status(&strict.before(&plain.meta())), Some(400));
    let json = Req::new("POST", "/x")
        .header("Content-Type", "application/vnd.api+json")
        .body("{}");
    assert!(strict.before(&json.meta()).is_next());
}

#[test]
fn cache_keys_can_name_one_query_parameter() {
    let mw = RedisCacheMiddleware::new(
        60,
        vec!["query:page".into()],
        vec![],
        vec![],
        vec![],
        "",
        "",
        true,
        "",
    );
    let mut req = Req::new("GET", "/items");
    req.query.insert("page".into(), vec!["2".into()]);
    req.query.insert("sort".into(), vec!["asc".into()]);
    assert_eq!(
        mw.build_cache_key(&req.meta()),
        "octopus:cache:GET:/items:page=2"
    );
}

#[test]
fn rate_limit_keys_use_the_username_and_tenant_claims() {
    let by_user = RateLimitMiddleware::new(1, 60, "user", HashMap::new(), vec![], vec![], None);
    let mut req = Req::new("GET", "/x");
    req.context.insert(
        "auth_claims".into(),
        Value::Object(crate::vmap! { "username" => "ann", "tenant_id" => "acme" }),
    );
    assert!(by_user.before(&req.meta()).is_next());
    let again = by_user.before(&req.meta());
    assert_eq!(
        body(&again)["details"].get("rate_limited_key"),
        Some(&Value::from("user:ann"))
    );

    let by_tenant = RateLimitMiddleware::new(1, 60, "tenant", HashMap::new(), vec![], vec![], None);
    assert!(by_tenant.before(&req.meta()).is_next());
    let again = by_tenant.before(&req.meta());
    assert_eq!(
        body(&again)["details"].get("rate_limited_key"),
        Some(&Value::from("tenant:acme"))
    );
}

fn hooked(config: &str, hooks: MiddlewareHooks) -> Arc<dyn Middleware> {
    let cfg = crate::domain::models::MiddlewareConfig::from_value(&parse(config).unwrap()).unwrap();
    build_middleware_with_hooks(&cfg, None, None, &hooks).unwrap()
}

#[test]
fn a_token_validator_given_in_code_wins_and_its_claims_are_mapped() {
    let hooks = MiddlewareHooks {
        token_validator: Some(Arc::new(|token: &str| {
            if token == "good" {
                Ok(parse(r#"{"sub": "u1", "tier": "gold"}"#)
                    .unwrap()
                    .as_object()
                    .unwrap()
                    .clone())
            } else {
                Err("unknown token".to_string())
            }
        })),
        claims_mapper: Some(Arc::new(|claims: &ValueMap| {
            let mut out = ValueMap::new();
            out.insert("customer".to_string(), claims["sub"].clone());
            Ok(out)
        })),
        ..Default::default()
    };
    let mw = hooked(
        r#"{"name": "BearerAuth", "config": {"jwt_secret": "s"}}"#,
        hooks,
    );
    let ok = mw.before(
        &Req::new("GET", "/x")
            .header("Authorization", "Bearer good")
            .meta(),
    );
    assert!(ok.is_next());
    assert_eq!(
        ok.context["workflow_injections"],
        parse(r#"{"customer": "u1"}"#).unwrap()
    );
    let bad = mw.before(
        &Req::new("GET", "/x")
            .header("Authorization", "Bearer bad")
            .meta(),
    );
    assert_eq!(status(&bad), Some(401));
    assert!(body(&bad)["detail"]
        .to_display_string()
        .contains("unknown token"));
}

#[test]
fn a_claims_mapper_error_refuses_as_not_authorized() {
    let hooks = MiddlewareHooks {
        token_validator: Some(Arc::new(|_: &str| Ok(ValueMap::new()))),
        claims_mapper: Some(Arc::new(|_: &ValueMap| Err("no tenant".to_string()))),
        ..Default::default()
    };
    let mw = hooked(r#"{"name": "BearerAuth"}"#, hooks);
    let d = mw.before(
        &Req::new("GET", "/x")
            .header("Authorization", "Bearer t")
            .meta(),
    );
    assert_eq!(status(&d), Some(403));
    assert!(body(&d)["detail"]
        .to_display_string()
        .contains("Claims mapping error: no tenant"));
}

#[test]
fn a_role_extractor_names_the_callers_roles() {
    let hooks = MiddlewareHooks {
        role_extractor: Some(Arc::new(|req: &RequestMeta| {
            match req.header("X-Staff").as_str() {
                "yes" => Ok(vec!["admin".to_string()]),
                "broken" => Err("directory down".to_string()),
                _ => Ok(vec![]),
            }
        })),
        ..Default::default()
    };
    let mw = hooked(
        r#"{"name": "RoleAuthorization", "config": {"required_roles": ["admin"]}}"#,
        hooks,
    );
    assert!(mw
        .before(&Req::new("GET", "/x").header("X-Staff", "yes").meta())
        .is_next());
    assert_eq!(status(&mw.before(&Req::new("GET", "/x").meta())), Some(403));
    let d = mw.before(&Req::new("GET", "/x").header("X-Staff", "broken").meta());
    assert!(body(&d)["detail"]
        .to_display_string()
        .contains("Role extraction failed: directory down"));
}

#[test]
fn rate_limit_hooks_set_the_key_and_the_limit() {
    let hooks = MiddlewareHooks {
        rate_limit_key: Some(Arc::new(|req: &RequestMeta| {
            Ok(format!("acct:{}", req.header("X-Account")))
        })),
        rate_limit: Some(Arc::new(|req: &RequestMeta| {
            if req.header("X-Account") == "big" {
                Ok(3)
            } else {
                Err("use the default".to_string())
            }
        })),
        ..Default::default()
    };
    let mw = hooked(r#"{"name": "RateLimit", "config": {"limit": 1}}"#, hooks);
    let big = Req::new("GET", "/x").header("X-Account", "big");
    for _ in 0..3 {
        assert!(mw.before(&big.meta()).is_next());
    }
    let refused = mw.before(&big.meta());
    assert_eq!(status(&refused), Some(429));
    assert!(body(&refused)
        .values()
        .any(|v| v.to_json_string().contains("acct:big")));
    // The limit hook failed: the configured limit (1), counted per account.
    let small = Req::new("GET", "/x").header("X-Account", "small");
    assert!(mw.before(&small.meta()).is_next());
    assert_eq!(status(&mw.before(&small.meta())), Some(429));
}

#[test]
fn ip_hooks_have_their_say_or_the_whole_answer() {
    let validator = MiddlewareHooks {
        ip_validator: Some(Arc::new(|ip: &str, _: &RequestMeta| {
            Ok(if ip == "10.0.0.7" { Some(true) } else { None })
        })),
        ..Default::default()
    };
    // Not in the allowed list, but the validator says yes.
    let mw = hooked(
        r#"{"name": "IpWhitelist", "config": {"allowed_ips": ["192.168.0.0/16"]}}"#,
        validator,
    );
    assert!(mw.before(&Req::new("GET", "/x").meta()).is_next());
    // The blocked list still comes first.
    let validator = MiddlewareHooks {
        ip_validator: Some(Arc::new(|_: &str, _: &RequestMeta| Ok(Some(true)))),
        ..Default::default()
    };
    let mw = hooked(
        r#"{"name": "IpWhitelist", "config": {"blocked_ips": ["10.0.0.0/8"]}}"#,
        validator,
    );
    assert_eq!(status(&mw.before(&Req::new("GET", "/x").meta())), Some(403));

    let decides = MiddlewareHooks {
        ip_allowed: Some(Arc::new(|_: &str, req: &RequestMeta| {
            Ok(req.header("X-Pass") == "1")
        })),
        ..Default::default()
    };
    let mw = hooked(
        r#"{"name": "IpWhitelist", "config": {"blocked_ips": ["10.0.0.0/8"]}}"#,
        decides,
    );
    assert!(mw
        .before(&Req::new("GET", "/x").header("X-Pass", "1").meta())
        .is_next());
    assert_eq!(status(&mw.before(&Req::new("GET", "/x").meta())), Some(403));
}

#[test]
fn cache_hooks_set_the_key_and_the_bypass() {
    let hooks = MiddlewareHooks {
        cache_key: Some(Arc::new(|req: &RequestMeta| {
            Ok(format!("mine:{}", req.path))
        })),
        cache_bypass: Some(Arc::new(|req: &RequestMeta| {
            Ok(req.header("X-Fresh") == "1")
        })),
        ..Default::default()
    };
    let mw = hooked(
        r#"{"name": "RedisCache", "config": {"methods": ["GET"], "redis_url": "127.0.0.1:1"}}"#,
        hooks,
    );
    let miss = mw.before(&Req::new("GET", "/items").meta());
    assert_eq!(miss.headers["X-Cache-Key"], "mine:/items");
    let bypass = mw.before(
        &Req::new("GET", "/items")
            .header("X-Fresh", "1")
            .header("Cache-Control", "max-age=60")
            .meta(),
    );
    assert_eq!(bypass.headers["X-Cache"], "BYPASS");
    // With a bypass hook, Cache-Control: no-cache is the hook's business.
    let kept = mw.before(
        &Req::new("GET", "/items")
            .header("Cache-Control", "no-cache")
            .meta(),
    );
    assert_eq!(kept.headers["X-Cache"], "MISS");
}

// --- D30: who called, and how ---

fn jwt(secret: &str, claims: &str) -> String {
    let head = base64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let claims = base64url_encode(claims.as_bytes());
    let sig = base64url_encode(&hmac_sha256(
        secret.as_bytes(),
        format!("{}.{}", head, claims).as_bytes(),
    ));
    format!("{}.{}.{}", head, claims, sig)
}

fn mw_cfg(yaml: &str) -> crate::domain::models::MiddlewareConfig {
    let v = crate::yaml::parse_yaml(yaml).unwrap();
    crate::domain::models::MiddlewareConfig::from_value(&v).unwrap()
}

#[test]
fn named_api_keys_record_the_caller_and_never_the_key() {
    let mw = build_middleware(
        &mw_cfg("name: ApiKeyAuthMiddleware\nconfig:\n  api_keys:\n    checkout-web: k-7f3a9c\n"),
        None,
        None,
    )
    .unwrap();
    let ok = mw.before(&Req::new("GET", "/a").header("x-api-key", "k-7f3a9c").meta());
    assert!(ok.is_next());
    assert_eq!(ok.context["auth"], Value::String("api_key".into()));
    assert_eq!(
        ok.context["client_id"],
        Value::String("checkout-web".into())
    );
    assert!(!ok.context.contains_key("user_id"));
    assert!(!ok.context.values().any(|v| v.as_str() == Some("k-7f3a9c")));
    let bad = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-nope").meta());
    assert_eq!(status(&bad), Some(401));
}

#[test]
fn a_listed_api_key_is_known_by_its_fingerprint() {
    let mw = build_middleware(
        &mw_cfg("name: ApiKeyAuthMiddleware\nconfig: {valid_keys: [k1]}\n"),
        None,
        None,
    )
    .unwrap();
    let ok = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k1").meta());
    // SHA-256("k1") starts 0ed5fdcb...
    let id = ok.context["client_id"].as_str().unwrap().to_string();
    assert_eq!(id, api_key_fingerprint("k1"));
    assert!(id.starts_with("key:") && id.len() == 12, "{}", id);
    assert_ne!(api_key_fingerprint("k1"), api_key_fingerprint("k2"));
}

#[test]
fn api_keys_come_from_the_environment_when_the_config_gives_none() {
    let cfg = |yaml: &str| mw_cfg(yaml).config;
    let env = Some(" checkout-web = k-7f3a9c, partner=a1b2==,, ");
    let none = cfg("name: ApiKeyAuthMiddleware\n");
    let keys = api_keys_from(&none, env).unwrap();
    assert!(keys.listed.is_empty() && keys.roles.is_empty());
    assert_eq!(
        keys.named,
        vec![
            ("checkout-web".to_string(), "k-7f3a9c".to_string()),
            ("partner".to_string(), "a1b2==".to_string()),
        ]
    );
    // Keys in the blueprint win, even an empty list; null counts as none.
    for yaml in [
        "name: ApiKeyAuthMiddleware\nconfig: {api_keys: [k1]}\n",
        "name: ApiKeyAuthMiddleware\nconfig: {valid_keys: {a: k1}}\n",
        "name: ApiKeyAuthMiddleware\nconfig: {api_keys: []}\n",
    ] {
        let keys = api_keys_from(&cfg(yaml), env).unwrap();
        assert!(keys.listed.len() + keys.named.len() <= 1, "{}", yaml);
        assert!(keys.named.iter().all(|(n, _)| n == "a"), "{}", yaml);
    }
    let null = cfg("name: ApiKeyAuthMiddleware\nconfig: {api_keys: null}\n");
    assert_eq!(api_keys_from(&null, env).unwrap().named.len(), 2);
    // Unset or blank: no keys, as before.
    assert_eq!(api_keys_from(&none, None).unwrap(), ApiKeys::default());
    assert_eq!(
        api_keys_from(&none, Some("  ")).unwrap(),
        ApiKeys::default()
    );
}

#[test]
fn bad_api_keys_in_the_environment_are_refused_without_showing_a_key() {
    let none = mw_cfg("name: ApiKeyAuthMiddleware\n").config;
    for (env, want) in [
        ("a=k1,s3cr3t-key", "entry 2 has no name"),
        ("=s3cr3t-key", "entry 1 has no name"),
        ("a=k1, b= ", "\"b\" is empty"),
        ("a=s3cr3t|key", "\"a\" holds ':' or '|'"),
        ("a=s3cr3t:", "\"a\" has an empty role"),
        ("a=s3cr3t:x||y", "\"a\" has an empty role"),
        ("a=s3cr3t:x:y", "\"a\" has a role holding"),
        ("a=k1,a=s3cr3t-key", "\"a\" is given twice"),
        (
            "a=s3cr3t-key,b=s3cr3t-key",
            "\"a\" and \"b\" are the same key",
        ),
    ] {
        let msg = api_keys_from(&none, Some(env)).unwrap_err();
        assert!(msg.starts_with("OCTOPUS_API_KEYS: "), "{}", msg);
        assert!(msg.contains(want), "{} -> {}", env, msg);
        assert!(!msg.contains("s3cr3t") && !msg.contains("k1"), "{}", msg);
    }
}

#[test]
fn named_keys_carry_roles_in_the_blueprint_and_the_environment() {
    // D31: `{key, roles}` in a map, `name=key:role1|role2` in the variable.
    let keys = api_keys_from(
        &mw_cfg(
            "name: ApiKeyAuthMiddleware\nconfig:\n  api_keys:\n    back-office: {key: k-2c71d0, roles: [admin, \" ops \"]}\n    checkout-web: k-7f3a9c\n",
        )
        .config,
        None,
    )
    .unwrap();
    assert_eq!(keys.named.len(), 2);
    assert_eq!(
        keys.roles,
        BTreeMap::from([(
            "back-office".to_string(),
            vec!["admin".to_string(), "ops".to_string()]
        )])
    );
    let env = api_keys_from(
        &mw_cfg("name: ApiKeyAuthMiddleware\n").config,
        Some(
            "back-office=k-2c71d0:admin, partner-acme = k-91be42 : partner | billing, web=k-7f3a9c",
        ),
    )
    .unwrap();
    assert_eq!(
        env.named,
        vec![
            ("back-office".to_string(), "k-2c71d0".to_string()),
            ("partner-acme".to_string(), "k-91be42".to_string()),
            ("web".to_string(), "k-7f3a9c".to_string()),
        ]
    );
    assert_eq!(env.roles["partner-acme"], vec!["partner", "billing"]);
    assert!(!env.roles.contains_key("web"));

    let bad = |config: &str| {
        api_keys_from(
            &mw_cfg(&format!(
                "name: ApiKeyAuthMiddleware\nconfig:\n  api_keys:\n    a: {}\n",
                config
            ))
            .config,
            None,
        )
        .unwrap_err()
    };
    for (config, want) in [
        ("{key: s3cr3t, roles: admin}", "must be a list of names"),
        ("{key: s3cr3t, roles: [1]}", "must be a list of names"),
        ("{key: s3cr3t, roles: [\"\"]}", "has an empty role"),
        ("{key: s3cr3t, roles: [\"a:b\"]}", "has a role holding"),
        ("{key: s3cr3t, role: admin}", "give only key and roles"),
        ("{roles: [admin]}", "\"a\" is empty"),
        ("{key: 12}", "must be a string"),
    ] {
        let msg = bad(config);
        assert!(msg.contains(want), "{} -> {}", config, msg);
        assert!(!msg.contains("s3cr3t"), "{}", msg);
    }
}

fn api_key_mw(
    config: ValueMap,
    activity: &str,
    executor: Option<Arc<dyn IActivityExecutor>>,
) -> Arc<dyn Middleware> {
    let cfg = crate::domain::models::MiddlewareConfig {
        name: "ApiKeyAuthMiddleware".to_string(),
        activity: activity.to_string(),
        config,
        ..Default::default()
    };
    build_middleware(&cfg, executor, None).expect("a built-in")
}

fn roles_of(d: &Decision) -> Vec<String> {
    match d.context.get("roles") {
        Some(Value::Array(items)) => items.iter().map(|v| v.to_display_string()).collect(),
        other => panic!("no roles: {:?}", other),
    }
}

#[test]
fn every_auth_middleware_records_the_callers_roles() {
    let mw = build_middleware(
        &mw_cfg("name: ApiKeyAuthMiddleware\nconfig:\n  api_keys:\n    back-office: {key: k-2c71d0, roles: [admin]}\n    web: k-7f3a9c\n  valid_keys: []\n"),
        None,
        None,
    )
    .unwrap();
    let ok = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-2c71d0").meta());
    assert_eq!(roles_of(&ok), vec!["admin"]);
    let ok = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-7f3a9c").meta());
    assert!(roles_of(&ok).is_empty());

    let bearer = build_middleware(
        &mw_cfg("name: BearerAuthAndClaimsMiddleware\nconfig: {jwt_secret: s}\n"),
        None,
        None,
    )
    .unwrap();
    for (claims, want) in [
        (r#"{"sub":"u","roles":["a","b"]}"#, vec!["a", "b"]),
        (r#"{"sub":"u","role":"a"}"#, vec!["a"]),
        (r#"{"sub":"u"}"#, vec![]),
    ] {
        let tok = jwt("s", claims);
        let d = bearer.before(
            &Req::new("GET", "/a")
                .header("Authorization", &format!("Bearer {}", tok))
                .meta(),
        );
        assert_eq!(roles_of(&d), want, "{}", claims);
    }
}

#[test]
fn the_role_check_trusts_the_roles_header_only_when_the_blueprint_names_it() {
    let guarded = |config: ValueMap| built("RoleAuthorizationMiddleware", config);
    let roles = crate::vmap! { "required_roles" => vec!["admin"] };
    let mut with_header = roles.clone();
    with_header.insert("roles_header".into(), Value::from("X-User-Roles"));

    // Nobody authenticated: the header counts only with `roles_header`.
    let anonymous = Req::new("GET", "/x").header("X-User-Roles", "admin");
    assert_eq!(
        status(&guarded(roles.clone()).before(&anonymous.meta())),
        Some(403)
    );
    assert!(guarded(with_header.clone())
        .before(&anonymous.meta())
        .is_next());

    // An API key caller without roles: the header never counts (the D31 bypass).
    let mut key_caller = Req::new("GET", "/x").header("X-User-Roles", "admin");
    key_caller
        .context
        .insert("auth".into(), Value::from("api_key"));
    key_caller
        .context
        .insert("roles".into(), Value::Array(vec![]));
    assert_eq!(
        status(&guarded(roles.clone()).before(&key_caller.meta())),
        Some(403)
    );
    assert_eq!(
        status(&guarded(with_header.clone()).before(&key_caller.meta())),
        Some(403)
    );

    // Even if an older host carries no roles: someone authenticated.
    let mut bare = Req::new("GET", "/x").header("X-User-Roles", "admin");
    bare.context.insert("auth".into(), Value::from("api_key"));
    assert_eq!(
        status(&guarded(with_header.clone()).before(&bare.meta())),
        Some(403)
    );

    // The key's own roles pass.
    let mut admin = Req::new("GET", "/x");
    admin.context.insert("auth".into(), Value::from("api_key"));
    admin
        .context
        .insert("roles".into(), Value::Array(vec![Value::from("admin")]));
    assert!(guarded(roles).before(&admin.meta()).is_next());
}

/// A lookup activity that knows one key, counting its calls and keeping
/// what it got.
fn lookup_executor(
    answer: fn(&ValueMap) -> Result<ValueMap, String>,
) -> (Arc<CallableActivityExecutor>, Arc<Mutex<Vec<ValueMap>>>) {
    let executor = CallableActivityExecutor::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    executor.register_activity(
        "VerifyApiKey",
        Arc::new(move |input: &ValueMap| {
            seen.lock().unwrap().push(input.clone());
            answer(input)
        }),
    );
    (executor, calls)
}

fn partner_acme(input: &ValueMap) -> Result<ValueMap, String> {
    if input["key_sha256"].as_str() == Some(api_key_sha256("k-91be42").as_str()) {
        Ok(crate::vmap! { "client_id" => "partner-acme", "roles" => vec!["partner"] })
    } else {
        Ok(ValueMap::new())
    }
}

#[test]
fn a_lookup_activity_finds_keys_no_static_key_matches() {
    let (executor, calls) = lookup_executor(partner_acme);
    let mw = api_key_mw(
        crate::vmap! { "api_keys" => Value::Object(crate::vmap! { "web" => "k-7f3a9c" }) },
        "VerifyApiKey",
        Some(executor),
    );
    let ok = mw.before(
        &Req::new("POST", "/orders")
            .header("X-API-Key", "k-91be42")
            .meta(),
    );
    assert!(ok.is_next());
    assert_eq!(ok.context["client_id"], Value::from("partner-acme"));
    assert_eq!(ok.context["auth"], Value::from("api_key"));
    assert_eq!(roles_of(&ok), vec!["partner"]);
    {
        let calls = calls.lock().unwrap();
        let input = &calls[0];
        assert_eq!(input["key_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(input["header"], Value::from("X-API-Key"));
        assert_eq!(input["route"], Value::from("/orders"));
        assert_eq!(input["method"], Value::from("POST"));
        assert!(
            !format!("{:?}", input).contains("k-91be42"),
            "the key reached the activity"
        );
    }

    // A static key matches first, without asking the activity.
    let ok = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-7f3a9c").meta());
    assert_eq!(ok.context["client_id"], Value::from("web"));
    assert_eq!(calls.lock().unwrap().len(), 1);

    // An unknown key is a wrong key, 401; no cache, so each asks again.
    let bad = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-nope").meta());
    assert_eq!(status(&bad), Some(401));
    assert_eq!(body(&bad)["error"], Value::from("InvalidApiKeyException"));
    mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-91be42").meta());
    assert_eq!(calls.lock().unwrap().len(), 3);
}

#[test]
fn found_callers_are_cached_and_unknown_keys_never_are() {
    let (executor, calls) = lookup_executor(partner_acme);
    let mw = api_key_mw(
        crate::vmap! { "cache_seconds" => 60 },
        "VerifyApiKey",
        Some(executor),
    );
    for _ in 0..3 {
        let ok = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-91be42").meta());
        assert_eq!(ok.context["client_id"], Value::from("partner-acme"));
    }
    assert_eq!(calls.lock().unwrap().len(), 1);
    for _ in 0..2 {
        mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-nope").meta());
    }
    assert_eq!(calls.lock().unwrap().len(), 3);
}

#[test]
fn a_failing_or_missing_lookup_activity_answers_503() {
    let (executor, _) = lookup_executor(|_| Err("database down".to_string()));
    let mw = api_key_mw(ValueMap::new(), "VerifyApiKey", Some(executor.clone()));
    let d = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-1").meta());
    assert_eq!(status(&d), Some(503));
    assert_eq!(body(&d)["error"], Value::from("ApiKeyLookupFailed"));

    // Nonsense (roles without a client_id) is a failure too, not a wrong key.
    let (odd, _) = lookup_executor(|_| Ok(crate::vmap! { "roles" => vec!["admin"] }));
    let d = api_key_mw(ValueMap::new(), "VerifyApiKey", Some(odd))
        .before(&Req::new("GET", "/a").header("X-API-Key", "k-1").meta());
    assert_eq!(status(&d), Some(503));

    // Named, never registered.
    let d = api_key_mw(ValueMap::new(), "NoSuchActivity", Some(executor))
        .before(&Req::new("GET", "/a").header("X-API-Key", "k-1").meta());
    assert_eq!(status(&d), Some(503));
    let d = api_key_mw(ValueMap::new(), "VerifyApiKey", None)
        .before(&Req::new("GET", "/a").header("X-API-Key", "k-1").meta());
    assert_eq!(status(&d), Some(503));
}

#[test]
fn the_lookup_activitys_own_error_can_be_mapped() {
    let (executor, _) =
        lookup_executor(|_| Err("[KeyExpired,Exception:500] key expired".to_string()));
    let cfg = crate::domain::models::MiddlewareConfig {
        name: "ApiKeyAuthMiddleware".to_string(),
        activity: "VerifyApiKey".to_string(),
        exceptions: vec![MiddlewareExceptionConfig {
            exception: "KeyExpired".into(),
            code: 401,
            message: "This key has expired; ask for a new one".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mw = build_middleware(&cfg, Some(executor), None).unwrap();
    let d = mw.before(&Req::new("GET", "/a").header("X-API-Key", "k-1").meta());
    assert_eq!(status(&d), Some(401));
    assert_eq!(body(&d)["error"], Value::from("KeyExpired"));
    assert_eq!(
        body(&d)["detail"],
        Value::from("This key has expired; ask for a new one")
    );
}

#[test]
fn cache_seconds_is_checked_at_load() {
    let load = |cache: &str| {
        let yaml = format!(
            "workflow_name: k\nversion: \"1\"\nmiddlewares:\n  - name: ApiKeyAuthMiddleware\n    activity: VerifyApiKey\n    config: {{cache_seconds: {}}}\nsteps:\n  - id: a\n    activity: A\n",
            cache
        );
        let bp = crate::domain::models::WorkflowBlueprint::from_yaml_str(&yaml).unwrap();
        validate_blueprint_middleware(&bp)
    };
    assert!(load("60").is_ok() && load("0").is_ok());
    for bad in ["-1", "1.5", "soon"] {
        let msg = load(bad).unwrap_err();
        assert!(msg.contains("cache_seconds"), "{} -> {}", bad, msg);
    }
}

#[test]
fn roles_is_an_audit_field_but_not_a_default_one() {
    assert!(AuditField::parse("roles").is_ok());
    assert!(!DEFAULT_AUDIT_FIELDS.contains(&"roles"));
}

#[test]
fn named_api_keys_are_checked() {
    let keys = |yaml: &str| api_keys_from_config(&mw_cfg(yaml).config);
    assert!(keys("name: ApiKeyAuthMiddleware\nconfig: {api_keys: {a: k1, b: k2}}\n").is_ok());
    let dup = keys("name: ApiKeyAuthMiddleware\nconfig: {api_keys: {a: k1, b: k1}}\n").unwrap_err();
    assert!(dup.contains("same key"), "{}", dup);
    let empty = keys("name: ApiKeyAuthMiddleware\nconfig: {api_keys: {a: \"\"}}\n").unwrap_err();
    assert!(empty.contains("empty"), "{}", empty);
    let nameless =
        keys("name: ApiKeyAuthMiddleware\nconfig: {api_keys: {\"\": k1}}\n").unwrap_err();
    assert!(nameless.contains("name"), "{}", nameless);
    let number = keys("name: ApiKeyAuthMiddleware\nconfig: {api_keys: {a: 12}}\n").unwrap_err();
    assert!(number.contains("string"), "{}", number);
}

#[test]
fn the_jwt_middleware_records_the_person_and_the_client() {
    let secret = "s3cret";
    let cfg = mw_cfg("name: BearerAuthAndClaimsMiddleware\nconfig: {jwt_secret: s3cret}\n");
    let mw = build_middleware(&cfg, None, None).unwrap();
    let call = |claims: &str| {
        mw.before(
            &Req::new("GET", "/me")
                .header("Authorization", &format!("Bearer {}", jwt(secret, claims)))
                .meta(),
        )
    };
    let d = call(r#"{"sub":"u-1","azp":"web-app"}"#);
    assert_eq!(d.context["auth"], Value::String("jwt".into()));
    assert_eq!(d.context["user_id"], Value::String("u-1".into()));
    assert_eq!(d.context["client_id"], Value::String("web-app".into()));
    let d = call(r#"{"sub":"u-1","user_id":"u-42","client_id":"svc"}"#);
    assert_eq!(d.context["user_id"], Value::String("u-42".into()));
    assert_eq!(d.context["client_id"], Value::String("svc".into()));
    let d = call(r#"{"scope":"x"}"#);
    assert_eq!(d.context["auth"], Value::String("jwt".into()));
    assert!(!d.context.contains_key("user_id") && !d.context.contains_key("client_id"));
}

#[test]
fn a_missing_credential_goes_on_under_any_or_allow_anonymous() {
    for yaml in [
        "name: ApiKeyAuthMiddleware\nauth_mode: any\nconfig: {api_keys: [k1]}\n",
        "name: ApiKeyAuthMiddleware\nconfig: {api_keys: [k1], allow_anonymous: true}\n",
        "name: BearerAuthAndClaimsMiddleware\nauth_mode: any\nconfig: {jwt_secret: s}\n",
        "name: BearerAuthAndClaimsMiddleware\nconfig: {jwt_secret: s, allow_anonymous: true}\n",
    ] {
        let mw = build_middleware(&mw_cfg(yaml), None, None).unwrap();
        let d = mw.before(&Req::new("GET", "/a").meta());
        assert!(d.is_next(), "{}", yaml);
        assert!(!d.context.contains_key("auth"), "{}", yaml);
        // A credential that is there but wrong is still refused.
        let wrong = Req::new("GET", "/a")
            .header("X-API-Key", "nope")
            .header("Authorization", "Bearer nope");
        assert_eq!(status(&mw.before(&wrong.meta())), Some(401), "{}", yaml);
    }
}

fn audit_with(fields: &str) -> (ResponseAuditMiddleware, Arc<Mutex<ValueMap>>) {
    let executor = CallableActivityExecutor::new();
    let seen = Arc::new(Mutex::new(ValueMap::new()));
    let seen2 = seen.clone();
    executor.register_activity(
        "Audit",
        Arc::new(move |input: &ValueMap| {
            *seen2.lock().unwrap() = input.clone();
            Ok(ValueMap::new())
        }),
    );
    let exec: Arc<dyn IActivityExecutor> = executor;
    let yaml = format!("name: ResponseAuditMiddleware\nactivity: Audit\n{}", fields);
    let mut mw = ResponseAuditMiddleware::new("Audit", false, vec![], Some(exec), None);
    mw.fields = parse_audit_fields(mw_cfg(&yaml).config.get("fields"), &[]).unwrap();
    (mw, seen)
}

fn run_audit(mw: &ResponseAuditMiddleware, req: &Req) {
    mw.after(
        &req.meta(),
        &ResponseMeta {
            status: 201,
            body: b"",
            duration_ms: 2.5,
        },
    );
}

#[test]
fn the_default_audit_has_the_caller_and_no_customer_tier() {
    let (mw, seen) = audit_with("");
    let mut req = Req::new("POST", "/orders");
    req.context
        .insert("auth".into(), Value::String("api_key".into()));
    req.context
        .insert("client_id".into(), Value::String("checkout-web".into()));
    req.context
        .insert("customer_tier".into(), Value::String("GOLD".into()));
    run_audit(&mw, &req);
    let got = seen.lock().unwrap();
    let keys: Vec<&str> = got.keys().map(|k| k.as_str()).collect();
    let mut want = DEFAULT_AUDIT_FIELDS.to_vec();
    want.sort();
    assert_eq!(keys, want);
    assert_eq!(got["auth"], Value::String("api_key".into()));
    assert_eq!(got["client_id"], Value::String("checkout-web".into()));
    assert_eq!(got["user_id"], Value::Null);
    assert_eq!(got["job_id"], Value::Null);
}

#[test]
fn audit_fields_declare_the_payload() {
    let (mw, seen) = audit_with(
        "fields: [route, status_code, client_ip, \"claim:tenant_id\", \"claim:customer_tier\", \"header:X-Request-ID\", \"query:channel\", \"query:missing\"]\n",
    );
    let mut req = Req::new("POST", "/orders").header("x-request-id", "r-9");
    req.query
        .insert("channel".into(), vec!["web".into(), "app".into()]);
    req.context.insert(
        "auth_claims".into(),
        Value::Object(crate::vmap! {"tenant_id" => "t-1"}),
    );
    run_audit(&mw, &req);
    let got = seen.lock().unwrap();
    assert_eq!(got.len(), 8);
    assert_eq!(got["route"], Value::String("/orders".into()));
    assert_eq!(got["status_code"], Value::Int(201));
    assert_eq!(got["client_ip"], Value::String("10.0.0.7".into()));
    assert_eq!(got["tenant_id"], Value::String("t-1".into()));
    assert_eq!(got["customer_tier"], Value::Null);
    assert_eq!(got["X-Request-ID"], Value::String("r-9".into()));
    assert_eq!(got["channel"], Value::String("web".into()));
    assert_eq!(got["missing"], Value::Null);
}

#[test]
fn audit_fields_are_checked() {
    let creds: Vec<String> = AUDIT_CREDENTIAL_HEADERS
        .iter()
        .map(|h| h.to_string())
        .collect();
    let check = |list: &str| {
        let v = parse(list).unwrap();
        parse_audit_fields(Some(&v), &creds)
    };
    assert!(check(r#"["job_id", "claim:sub", "header:X-Request-ID"]"#).is_ok());
    for (list, says) in [
        ("[\"customer_tier\"]", "unknown audit field"),
        ("[\"data:total\"]", "unknown audit field prefix"),
        ("[\"claim:\"]", "names nothing"),
        ("[\"user_id\", \"claim:user_id\"]", "arrive as \"user_id\""),
        ("[\"header:authorization\"]", "credential"),
        ("[\"header:Cookie\"]", "credential"),
        ("[\"header:x-api-key\"]", "credential"),
        ("[1]", "not a string"),
        ("\"route\"", "must be a list"),
    ] {
        let err = check(list).unwrap_err();
        assert!(err.contains(says), "{} -> {}", list, err);
    }
}

#[test]
fn the_auth_check_names_what_a_path_accepts() {
    let configs: Vec<_> = [
        "name: BearerAuthAndClaimsMiddleware\nauth_mode: any\nincludes: [/api/checkout/*, /api/account/*]\nexcludes: [/api/checkout/quote]\n",
        "name: CorrelationIdMiddleware\nauth_mode: any\n",
        "name: ApiKeyAuthMiddleware\nauth_mode: any\nincludes: [/api/checkout/*, /api/partner/*]\n",
        "name: ResponseAuditMiddleware\nauth_mode: any\nactivity: Audit\n",
    ]
    .iter()
    .map(|y| mw_cfg(y))
    .collect();
    let (after, check) = build_auth_check(&configs, &BTreeMap::new(), None, None).unwrap();
    assert_eq!(after, 2);
    let message = |d: &Decision| body(d)["detail"].as_str().unwrap_or("").to_string();

    let d = check.before(&Req::new("POST", "/api/checkout/orders").meta());
    assert_eq!(status(&d), Some(401));
    assert_eq!(
        body(&d)["error"],
        Value::String("UserNotAuthenticated".into())
    );
    assert_eq!(
        message(&d),
        "Authentication required: send an Authorization bearer token or an X-API-Key header"
    );
    let d = check.before(&Req::new("POST", "/api/checkout/quote").meta());
    assert_eq!(
        message(&d),
        "Authentication required: send an X-API-Key header"
    );
    let d = check.before(&Req::new("GET", "/api/account/me").meta());
    assert_eq!(
        message(&d),
        "Authentication required: send an Authorization bearer token"
    );
    for open in ["/api/catalog", "/health", "/healthz"] {
        assert!(
            check.before(&Req::new("GET", open).meta()).is_next(),
            "{}",
            open
        );
    }

    let mut called = Req::new("POST", "/api/checkout/orders");
    called
        .context
        .insert("auth".into(), Value::String("api_key".into()));
    assert!(check.before(&called.meta()).is_next());

    let both = Req::new("POST", "/api/checkout/orders")
        .header("Authorization", "Bearer t")
        .header("X-API-Key", "k");
    let d = check.before(&both.meta());
    assert_eq!(status(&d), Some(400));
    assert!(message(&d).contains("one credential"), "{}", message(&d));
    // Only the middleware that cover a path count: the JWT one excludes the quote.
    let mut quote = Req::new("POST", "/api/checkout/quote")
        .header("Authorization", "Bearer t")
        .header("X-API-Key", "k");
    quote
        .context
        .insert("auth".into(), Value::String("api_key".into()));
    assert!(check.before(&quote.meta()).is_next());
}

#[test]
fn the_auth_check_needs_any_and_respects_allow_anonymous() {
    let all: Vec<_> = ["name: ApiKeyAuthMiddleware\nconfig: {api_keys: [k]}\n"]
        .iter()
        .map(|y| mw_cfg(y))
        .collect();
    assert!(build_auth_check(&all, &BTreeMap::new(), None, None).is_none());
    assert!(build_auth_check(
        &[mw_cfg("name: CorrelationIdMiddleware\nauth_mode: any\n")],
        &BTreeMap::new(),
        None,
        None
    )
    .is_none());

    let anon: Vec<_> = [
        "name: BearerAuthAndClaimsMiddleware\nauth_mode: any\nconfig: {allow_anonymous: true}\n",
        "name: ApiKeyAuthMiddleware\nauth_mode: any\nincludes: [/partner/*]\n",
    ]
    .iter()
    .map(|y| mw_cfg(y))
    .collect();
    let (_, check) = build_auth_check(&anon, &BTreeMap::new(), None, None).unwrap();
    assert!(check.before(&Req::new("GET", "/shop").meta()).is_next());
    assert_eq!(
        status(&check.before(&Req::new("GET", "/partner/x").meta())),
        Some(401)
    );
}

#[test]
fn middleware_registered_as_auth_takes_part() {
    let configs = vec![mw_cfg("name: SessionAuth\nauth_mode: any\n")];
    assert!(build_auth_check(&configs, &BTreeMap::new(), None, None).is_none());
    let code = BTreeMap::from([("SessionAuth".to_string(), "a session cookie".to_string())]);
    let (_, check) = build_auth_check(&configs, &code, None, None).unwrap();
    let d = check.before(&Req::new("GET", "/a").meta());
    assert_eq!(
        body(&d)["detail"],
        Value::String("Authentication required: send a session cookie".into())
    );
    let code = BTreeMap::from([("SessionAuth".to_string(), String::new())]);
    let (_, check) = build_auth_check(&configs, &code, None, None).unwrap();
    let d = check.before(&Req::new("GET", "/a").meta());
    assert_eq!(
        body(&d)["detail"],
        Value::String("Authentication required: send credentials for SessionAuth".into())
    );
}

#[test]
fn the_auth_check_follows_the_auth_middlewares_exceptions() {
    let configs = vec![mw_cfg(
        "name: ApiKeyAuthMiddleware\nauth_mode: any\nexceptions:\n  - exception: UserNotAuthenticated\n    code: 403\n    message: Who are you?\n",
    )];
    let (_, check) = build_auth_check(&configs, &BTreeMap::new(), None, None).unwrap();
    let d = check.before(&Req::new("GET", "/a").meta());
    assert_eq!(status(&d), Some(403));
}
