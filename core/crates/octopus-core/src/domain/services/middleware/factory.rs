//! Builds the built-in middleware a blueprint's `middlewares:` list names.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::builtins::*;
use super::request::{ErrorResponder, Middleware};
use crate::domain::models::{MiddlewareConfig, WorkflowBlueprint};
use crate::domain::ports::{IActivityExecutor, IAsyncActivityDispatcher};
use crate::json::{Value, ValueMap};

/// Payload validation's body limit when the blueprint sets none (10 MB).
pub const DEFAULT_MAX_BODY_BYTES: i32 = 10 * 1024 * 1024;

/// Host code that stands in for part of a built-in's check: a function an
/// SDK user gave in code, or a method a subclass overrides. The built-in
/// keeps the rest (the refusal, its headers, `exceptions:`).
#[derive(Clone, Default)]
pub struct MiddlewareHooks {
    /// Bearer auth: wins over `jwt_secret`.
    pub token_validator: Option<TokenValidatorFunc>,
    pub claims_mapper: Option<ClaimsMapperFunc>,
    /// Role authorization: the caller's roles.
    pub role_extractor: Option<RequestHook<Vec<String>>>,
    /// Rate limiting: the key a request counts against, and its limit.
    pub rate_limit_key: Option<RequestHook<String>>,
    pub rate_limit: Option<RequestHook<i32>>,
    /// IP filtering: a say after the blocked list, or the whole answer.
    pub ip_validator: Option<IpValidatorCallback>,
    pub ip_allowed: Option<IpDecisionHook>,
    /// Response cache: the key, and whether to bypass the cache.
    pub cache_key: Option<RequestHook<String>>,
    pub cache_bypass: Option<RequestHook<bool>>,
}

/// The built-in middleware `cfg` names, or `None` for a name the core does not
/// know (hosts check their own custom middleware first).
pub fn build_middleware(
    cfg: &MiddlewareConfig,
    executor: Option<Arc<dyn IActivityExecutor>>,
    dispatcher: Option<Arc<dyn IAsyncActivityDispatcher>>,
) -> Option<Arc<dyn Middleware>> {
    build_middleware_with_hooks(cfg, executor, dispatcher, &MiddlewareHooks::default())
}

/// `build_middleware`, with host code in place of parts of the check.
pub fn build_middleware_with_hooks(
    cfg: &MiddlewareConfig,
    executor: Option<Arc<dyn IActivityExecutor>>,
    dispatcher: Option<Arc<dyn IAsyncActivityDispatcher>>,
    hooks: &MiddlewareHooks,
) -> Option<Arc<dyn Middleware>> {
    let norm_name = cfg.name.trim().to_lowercase().replace(['_', '-'], "");

    match norm_name.as_str() {
        "bearerauthandclaimsmiddleware"
        | "bearerauth"
        | "bearerauthandclaims"
        | "jwtauthmiddleware"
        | "jwtauth" => {
            let env_secret = std::env::var("OCTOPUS_JWT_SECRET").unwrap_or_default();
            let secret = get_string_from_map(&cfg.config, "jwt_secret", &env_secret);
            let validator: Option<TokenValidatorFunc> = if let Some(v) = &hooks.token_validator {
                Some(v.clone())
            } else if !secret.is_empty() {
                Some(Arc::new(move |token: &str| {
                    verify_hs256_jwt(token, &secret)
                }))
            } else {
                None
            };
            let mut mw = BearerAuthAndClaimsMiddleware::new(
                validator,
                hooks.claims_mapper.clone(),
                cfg.excludes.clone(),
                cfg.exceptions.clone(),
                executor,
                dispatcher,
            );
            mw.token_header = get_string_from_map(&cfg.config, "token_header", "Authorization");
            mw.includes = cfg.includes.clone();
            mw.auth_any = cfg.auth_any();
            mw.allow_anonymous = get_bool_from_map(&cfg.config, "allow_anonymous", false);
            Some(Arc::new(mw))
        }
        "ratelimitmiddleware" | "ratelimit" | "ratelimiter" => {
            let def_lim = get_int_from_map(&cfg.config, "default_limit", 60);
            let limit = get_int_from_map(&cfg.config, "limit", def_lim);
            let def_win = get_int_from_map(&cfg.config, "window", 60);
            let window = get_int_from_map(&cfg.config, "window_seconds", def_win);
            let key_by = get_string_from_map(&cfg.config, "key_by", "client_ip");
            let tier_claim = get_string_from_map(&cfg.config, "tier_claim", "customer_tier");
            let tier_header = get_string_from_map(&cfg.config, "tier_header", "X-User-Tier");
            let tier_limits = get_map_string_int_from_map(&cfg.config, "tier_limits");

            let mut mw = RateLimitMiddleware::new(
                limit,
                window,
                &key_by,
                tier_limits,
                cfg.excludes.clone(),
                cfg.exceptions.clone(),
                executor,
            );
            mw.tier_claim = tier_claim;
            mw.tier_header = tier_header;
            mw.include_headers = get_bool_from_map(&cfg.config, "include_headers", true);
            mw.key_hook = hooks.rate_limit_key.clone();
            mw.limit_hook = hooks.rate_limit.clone();
            mw.includes = cfg.includes.clone();
            mw.errors.dispatcher = dispatcher;
            Some(Arc::new(mw))
        }
        "ipwhitelistmiddleware" | "ipwhitelist" | "ipfilter" | "ipfiltermiddleware" => {
            let def_allowed = get_string_slice_from_map(&cfg.config, "whitelist", Vec::new());
            let allowed = get_string_slice_from_map(&cfg.config, "allowed_ips", def_allowed);
            let def_blocked = get_string_slice_from_map(&cfg.config, "blacklist", Vec::new());
            let blocked = get_string_slice_from_map(&cfg.config, "blocked_ips", def_blocked);
            let mut mw = IpWhitelistMiddleware::new(
                allowed,
                blocked,
                hooks.ip_validator.clone(),
                cfg.excludes.clone(),
                cfg.exceptions.clone(),
                executor,
                dispatcher,
            );
            mw.includes = cfg.includes.clone();
            mw.allowed_hook = hooks.ip_allowed.clone();
            Some(Arc::new(mw))
        }
        "roleauthorizationmiddleware" | "roleauthorization" | "rbacmiddleware" | "rbac" => {
            let roles = get_string_slice_from_map(&cfg.config, "required_roles", Vec::new());
            let hdr = get_string_from_map(&cfg.config, "roles_header", "X-User-Roles");
            let mut mw = RoleAuthorizationMiddleware::new(
                roles,
                &hdr,
                cfg.excludes.clone(),
                cfg.exceptions.clone(),
                executor,
                dispatcher,
            );
            mw.includes = cfg.includes.clone();
            mw.role_extractor = hooks.role_extractor.clone();
            // The header counts only when the blueprint names it (D31).
            mw.trust_roles_header = cfg.config.get("roles_header").is_some_and(|v| !v.is_null());
            Some(Arc::new(mw))
        }
        "correlationidmiddleware" | "correlationid" | "requestidmiddleware" | "requestid" => {
            let hdr = get_string_from_map(&cfg.config, "header_name", "X-Correlation-ID");
            let mut mw = CorrelationIdMiddleware::new(&hdr, cfg.excludes.clone());
            mw.includes = cfg.includes.clone();
            Some(Arc::new(mw))
        }
        "apikeyauthmiddleware" | "apikeyauth" | "apikey" | "apikeyauthmw" => {
            let keys = api_keys_from_config(&cfg.config).unwrap_or_default();
            // The activity that looks up other keys (D31).
            let lookup = (!cfg.activity.trim().is_empty()).then(|| {
                let cache = get_int_from_map(&cfg.config, "cache_seconds", 0).max(0) as u64;
                KeyLookup::new(&cfg.activity, executor.clone(), cache)
            });
            let mut mw = ApiKeyAuthMiddleware::new(
                keys.listed,
                cfg.excludes.clone(),
                cfg.exceptions.clone(),
                executor,
                dispatcher,
            );
            mw.key_roles = keys.roles;
            mw.lookup = lookup;
            mw.header_name = get_string_from_map(&cfg.config, "header_name", "X-API-Key");
            mw.includes = cfg.includes.clone();
            mw.named_keys = keys.named;
            mw.auth_any = cfg.auth_any();
            mw.allow_anonymous = get_bool_from_map(&cfg.config, "allow_anonymous", false);
            Some(Arc::new(mw))
        }
        "rediscachemiddleware" | "rediscache" | "cachemiddleware" | "cache" => {
            let def_ttl = get_int_from_map(&cfg.config, "ttl", 300);
            let ttl = get_int_from_map(&cfg.config, "ttl_seconds", def_ttl);
            let key_strat = get_string_slice_from_map(&cfg.config, "key_strategy", Vec::new());
            let methods = get_string_slice_from_map(&cfg.config, "methods", Vec::new());
            let hdr_name = get_string_from_map(&cfg.config, "header_name", "X-Cache");
            let pfx = get_string_from_map(&cfg.config, "prefix", "octopus:cache");
            let cc_hdr = get_bool_from_map(&cfg.config, "cache_control_headers", true);
            let def_dsn = get_string_from_map(&cfg.config, "dsn", "127.0.0.1:6379");
            let r_url = get_string_from_map(&cfg.config, "redis_url", &def_dsn);
            let mut mw = RedisCacheMiddleware::new(
                ttl,
                key_strat,
                cfg.excludes.clone(),
                cfg.includes.clone(),
                methods,
                &hdr_name,
                &pfx,
                cc_hdr,
                &r_url,
            );
            mw.key_hook = hooks.cache_key.clone();
            mw.bypass_hook = hooks.cache_bypass.clone();
            Some(Arc::new(mw))
        }
        "payloadvalidationmiddleware"
        | "payloadvalidation"
        | "badrequestmiddleware"
        | "badrequest"
        | "validationmiddleware"
        | "validation"
        | "inputvalidationmiddleware"
        | "inputvalidation" => {
            let def_max = get_int_from_map(&cfg.config, "max_size", DEFAULT_MAX_BODY_BYTES);
            let max_size = get_int_from_map(&cfg.config, "max_body_size_bytes", def_max) as i64;
            let req_headers =
                get_string_slice_from_map(&cfg.config, "required_headers", Vec::new());
            let (req_fields_map, req_fields) =
                get_fields_map_from_config(&cfg.config, "required_fields");
            let mut mw = PayloadValidationMiddleware::new(
                max_size,
                req_headers,
                req_fields,
                req_fields_map,
                cfg.excludes.clone(),
                cfg.includes.clone(),
                cfg.exceptions.clone(),
                executor,
                dispatcher,
            );
            mw.require_json_body = get_bool_from_map(&cfg.config, "require_json_body", false);
            Some(Arc::new(mw))
        }
        "responseauditmiddleware" | "responseaudit" | "auditlogmiddleware" | "auditmiddleware" => {
            Some(Arc::new(build_audit(cfg, executor, dispatcher)))
        }
        _ => {
            if cfg.r#type.eq_ignore_ascii_case("post-request") && !cfg.activity.is_empty() {
                Some(Arc::new(build_audit(cfg, executor, dispatcher)))
            } else {
                None
            }
        }
    }
}

fn build_audit(
    cfg: &MiddlewareConfig,
    executor: Option<Arc<dyn IActivityExecutor>>,
    dispatcher: Option<Arc<dyn IAsyncActivityDispatcher>>,
) -> ResponseAuditMiddleware {
    // `activity` may sit under `config:` too, as other settings do.
    let activity = if cfg.activity.is_empty() {
        get_string_from_map(&cfg.config, "activity", "")
    } else {
        cfg.activity.clone()
    };
    let is_async = cfg.is_async
        || get_bool_from_map(&cfg.config, "async", false)
        || get_bool_from_map(&cfg.config, "is_async", false);
    let mut mw = ResponseAuditMiddleware::new(
        &activity,
        is_async,
        cfg.excludes.clone(),
        executor,
        dispatcher,
    );
    mw.includes = cfg.includes.clone();
    // A blueprint's `fields` were checked when it loaded.
    if let Ok(fields) = parse_audit_fields(cfg.config.get("fields"), &[]) {
        mw.fields = fields;
    }
    mw
}

/// The built-in auth middleware a name means (D30), from its normalized name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltInAuth {
    Bearer,
    ApiKey,
}

fn built_in_auth(name: &str) -> Option<BuiltInAuth> {
    match name.trim().to_lowercase().replace(['_', '-'], "").as_str() {
        "bearerauthandclaimsmiddleware"
        | "bearerauth"
        | "bearerauthandclaims"
        | "jwtauthmiddleware"
        | "jwtauth" => Some(BuiltInAuth::Bearer),
        "apikeyauthmiddleware" | "apikeyauth" | "apikey" | "apikeyauthmw" => {
            Some(BuiltInAuth::ApiKey)
        }
        _ => None,
    }
}

fn is_audit(cfg: &MiddlewareConfig) -> bool {
    match cfg
        .name
        .trim()
        .to_lowercase()
        .replace(['_', '-'], "")
        .as_str()
    {
        "responseauditmiddleware" | "responseaudit" | "auditlogmiddleware" | "auditmiddleware" => {
            true
        }
        _ => cfg.r#type.eq_ignore_ascii_case("post-request") && !cfg.activity.is_empty(),
    }
}

fn with_article(s: String) -> String {
    let an = s.chars().next().is_some_and(|c| "aeiouxAEIOUX".contains(c));
    format!("{} {}", if an { "an" } else { "a" }, s)
}

/// What `cfg` covers as an auth middleware (D30), or `None` when it isn't
/// one. `code_auth` maps the names of middleware registered in code as auth
/// to what a caller sends them; a name there wins over a built-in's.
pub fn auth_cover(
    cfg: &MiddlewareConfig,
    code_auth: &BTreeMap<String, String>,
) -> Option<AuthCover> {
    let name = cfg.name.trim();
    let (credential, header) = if let Some(credential) = code_auth.get(name) {
        let credential = if credential.trim().is_empty() {
            format!("credentials for {}", name)
        } else {
            credential.trim().to_string()
        };
        (credential, String::new())
    } else {
        match built_in_auth(name)? {
            BuiltInAuth::Bearer => {
                let h = get_string_from_map(&cfg.config, "token_header", "Authorization");
                (with_article(format!("{} bearer token", h)), h)
            }
            BuiltInAuth::ApiKey => {
                let h = get_string_from_map(&cfg.config, "header_name", "X-API-Key");
                (with_article(format!("{} header", h)), h)
            }
        }
    };
    Some(AuthCover {
        name: name.to_string(),
        excludes: cfg.excludes.clone(),
        includes: cfg.includes.clone(),
        allow_anonymous: get_bool_from_map(&cfg.config, "allow_anonymous", false),
        credential,
        header,
    })
}

/// The engine's check that someone authenticated (D30), for the middleware
/// `configs` in chain order, and the index it goes after (the last auth
/// middleware's). `None` when no auth middleware among them comes from a
/// blueprint with `auth: any`: with `all`, each refuses a missing
/// credential itself. Its refusals follow the auth middlewares' `exceptions`.
pub fn build_auth_check(
    configs: &[MiddlewareConfig],
    code_auth: &BTreeMap<String, String>,
    executor: Option<Arc<dyn IActivityExecutor>>,
    dispatcher: Option<Arc<dyn IAsyncActivityDispatcher>>,
) -> Option<(usize, Arc<dyn Middleware>)> {
    let mut covers = Vec::new();
    let mut exceptions = Vec::new();
    let mut last = None;
    for (i, cfg) in configs.iter().enumerate() {
        let Some(cover) = auth_cover(cfg, code_auth) else {
            continue;
        };
        last = Some(i);
        if cfg.auth_any() {
            covers.push(cover);
            exceptions.extend(cfg.exceptions.iter().cloned());
        }
    }
    if covers.is_empty() {
        return None;
    }
    let check = AuthCheckMiddleware {
        covers,
        errors: ErrorResponder::new(exceptions, executor, dispatcher),
    };
    Some((last?, Arc::new(check)))
}

/// An API key middleware's keys: those given in a list, those given by name,
/// and the roles of named keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiKeys {
    /// Keys given in a list; a caller with one is its fingerprint (D30).
    pub listed: Vec<String>,
    /// Keys given by name, as `(name, key)`; a caller with one is its name.
    pub named: Vec<(String, String)>,
    /// The roles of named keys, by name (D31); a key without roles has none.
    pub roles: BTreeMap<String, Vec<String>>,
}

/// The environment variable an API key middleware reads its keys from when
/// its config gives none: `name=key` pairs (or `name=key:role1|role2`, D31),
/// separated by commas.
pub const API_KEYS_ENV: &str = "OCTOPUS_API_KEYS";

/// An API key middleware's keys. `api_keys` wins over `valid_keys`; each may
/// be a list or a map from a name to a key (D30), or to `{key, roles}`
/// (D31). With neither, the keys come from `OCTOPUS_API_KEYS`, as
/// `jwt_secret` falls back to `OCTOPUS_JWT_SECRET`. Refused: a map with an
/// empty name or key, a key that isn't a string, one key under two names,
/// and roles that aren't a list of plain names.
pub fn api_keys_from_config(config: &ValueMap) -> Result<ApiKeys, String> {
    api_keys_from(config, std::env::var(API_KEYS_ENV).ok().as_deref())
}

/// [`api_keys_from_config`], with `env` as the value of `OCTOPUS_API_KEYS`.
pub fn api_keys_from(config: &ValueMap, env: Option<&str>) -> Result<ApiKeys, String> {
    let given = |key: &str| config.get(key).filter(|v| !matches!(v, Value::Null));
    match given("api_keys").or_else(|| given("valid_keys")) {
        Some(Value::Array(items)) => Ok(ApiKeys {
            listed: items
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect(),
            ..ApiKeys::default()
        }),
        Some(Value::Object(map)) => {
            let mut keys = ApiKeys::default();
            for (name, entry) in map {
                if name.trim().is_empty() {
                    return Err("an API key's name can't be empty".to_string());
                }
                let (key, roles) = match entry {
                    Value::Object(fields) => named_key_with_roles(name, fields)?,
                    other => (key_string(name, Some(other))?, Vec::new()),
                };
                add_named_key(&mut keys, name, key, roles)?;
            }
            Ok(keys)
        }
        Some(_) => Ok(ApiKeys::default()),
        None => parse_api_keys_env(env.unwrap_or("")),
    }
}

/// A named key's key: a non-empty string.
fn key_string(name: &str, value: Option<&Value>) -> Result<String, String> {
    match value {
        Some(Value::String(k)) if !k.is_empty() => Ok(k.clone()),
        Some(Value::String(_)) | Some(Value::Null) | None => {
            Err(format!("API key {:?} is empty", name))
        }
        _ => Err(format!("API key {:?} must be a string", name)),
    }
}

/// A named key given as `{key, roles}` (D31).
fn named_key_with_roles(name: &str, fields: &ValueMap) -> Result<(String, Vec<String>), String> {
    if let Some(other) = fields.keys().find(|k| *k != "key" && *k != "roles") {
        return Err(format!(
            "API key {:?} has {:?}; give only key and roles",
            name, other
        ));
    }
    let key = key_string(name, fields.get("key"))?;
    let roles = match fields.get("roles") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut roles = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(r) => roles.push(check_role(name, r)?),
                    None => {
                        return Err(format!(
                            "the roles of API key {:?} must be a list of names",
                            name
                        ))
                    }
                }
            }
            roles
        }
        Some(_) => {
            return Err(format!(
                "the roles of API key {:?} must be a list of names",
                name
            ))
        }
    };
    Ok((key, roles))
}

/// A role of a named key: not empty, and without `,`, `:` or `|`, which
/// separate keys and roles in `OCTOPUS_API_KEYS` (D31).
fn check_role(name: &str, role: &str) -> Result<String, String> {
    let role = role.trim();
    if role.is_empty() {
        return Err(format!("API key {:?} has an empty role", name));
    }
    if role.contains([',', ':', '|']) {
        return Err(format!(
            "API key {:?} has a role holding ',', ':' or '|'",
            name
        ));
    }
    Ok(role.to_string())
}

/// Adds a named key, refusing one key under two names.
fn add_named_key(
    keys: &mut ApiKeys,
    name: &str,
    key: String,
    roles: Vec<String>,
) -> Result<(), String> {
    if let Some((other, _)) = keys.named.iter().find(|(_, k)| *k == key) {
        return Err(format!(
            "API keys {:?} and {:?} are the same key; give each caller its own",
            other, name
        ));
    }
    keys.named.push((name.to_string(), key));
    if !roles.is_empty() {
        keys.roles.insert(name.to_string(), roles);
    }
    Ok(())
}

/// The keys in `OCTOPUS_API_KEYS`: `name=key` or `name=key:role1|role2`
/// pairs separated by commas. Spaces around a name, key or role are
/// dropped, and so are empty entries; a key may hold `=` but not `,`, `:` or
/// `|`. Refused: an entry without a name, an empty key, a key with `|`, an
/// empty role, a name used twice and one key under two names. A message
/// never shows a key.
pub fn parse_api_keys_env(value: &str) -> Result<ApiKeys, String> {
    let mut keys = ApiKeys::default();
    let entries = value.split(',').map(str::trim).filter(|e| !e.is_empty());
    for (i, entry) in entries.enumerate() {
        let (name, rest) = match entry.split_once('=') {
            Some((n, k)) if !n.trim().is_empty() => (n.trim(), k),
            _ => {
                return Err(format!(
                    "{}: entry {} has no name; write name=key",
                    API_KEYS_ENV,
                    i + 1
                ))
            }
        };
        let env_err = |msg: String| format!("{}: {}", API_KEYS_ENV, msg);
        let (key, roles) = match rest.split_once(':') {
            Some((k, r)) => (k.trim(), Some(r)),
            None => (rest.trim(), None),
        };
        if key.is_empty() {
            return Err(env_err(format!("API key {:?} is empty", name)));
        }
        if key.contains('|') {
            return Err(env_err(format!(
                "API key {:?} holds ':' or '|', which are kept for roles",
                name
            )));
        }
        let roles = match roles {
            Some(r) => r
                .split('|')
                .map(|role| check_role(name, role))
                .collect::<Result<Vec<_>, _>>()
                .map_err(env_err)?,
            None => Vec::new(),
        };
        if keys.named.iter().any(|(n, _)| n == name) {
            return Err(env_err(format!("API key {:?} is given twice", name)));
        }
        add_named_key(&mut keys, name, key.to_string(), roles).map_err(env_err)?;
    }
    Ok(keys)
}

/// The load checks on a blueprint's middleware (D30): API keys by name and
/// an audit's `fields`, which may not name a credential header (the API key
/// and JWT middlewares' own headers included).
pub fn validate_blueprint_middleware(bp: &WorkflowBlueprint) -> Result<(), String> {
    let mut credential_headers: Vec<String> = AUDIT_CREDENTIAL_HEADERS
        .iter()
        .map(|h| h.to_string())
        .collect();
    for cfg in &bp.middlewares {
        let err = |msg: String| {
            format!(
                "blueprint {:?} middleware {:?}: {}",
                bp.workflow_name, cfg.name, msg
            )
        };
        match built_in_auth(&cfg.name) {
            Some(BuiltInAuth::ApiKey) => {
                api_keys_from_config(&cfg.config).map_err(err)?;
                match cfg.config.get("cache_seconds") {
                    None | Some(Value::Null) => {}
                    Some(Value::Int(n)) if *n >= 0 => {}
                    Some(_) => {
                        return Err(err(
                            "cache_seconds must be a whole number of seconds, 0 or more"
                                .to_string(),
                        ))
                    }
                }
                credential_headers.push(get_string_from_map(
                    &cfg.config,
                    "header_name",
                    "X-API-Key",
                ));
            }
            Some(BuiltInAuth::Bearer) => {
                credential_headers.push(get_string_from_map(
                    &cfg.config,
                    "token_header",
                    "Authorization",
                ));
            }
            None => {}
        }
    }
    for cfg in bp.middlewares.iter().filter(|c| is_audit(c)) {
        parse_audit_fields(cfg.config.get("fields"), &credential_headers).map_err(|msg| {
            format!(
                "blueprint {:?} middleware {:?}: {}",
                bp.workflow_name, cfg.name, msg
            )
        })?;
    }
    Ok(())
}

fn get_int_from_map(m: &ValueMap, key: &str, def: i32) -> i32 {
    m.get(key)
        .and_then(|v| v.as_i64())
        .map(|n| n as i32)
        .unwrap_or(def)
}

fn get_string_from_map(m: &ValueMap, key: &str, def: &str) -> String {
    m.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| def.to_string())
}

fn get_string_slice_from_map(m: &ValueMap, key: &str, def: Vec<String>) -> Vec<String> {
    if let Some(Value::Array(arr)) = m.get(key) {
        arr.iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect()
    } else {
        def
    }
}

fn get_map_string_int_from_map(m: &ValueMap, key: &str) -> HashMap<String, i32> {
    let mut res = HashMap::new();
    if let Some(Value::Object(obj)) = m.get(key) {
        for (k, v) in obj {
            if let Some(n) = v.as_i64() {
                res.insert(k.clone(), n as i32);
            }
        }
    }
    res
}

fn get_bool_from_map(m: &ValueMap, key: &str, def: bool) -> bool {
    match m.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true") || s == "1",
        _ => def,
    }
}

fn get_fields_map_from_config(
    cfg: &ValueMap,
    key: &str,
) -> (HashMap<String, Vec<String>>, Vec<String>) {
    match cfg.get(key) {
        Some(Value::Array(arr)) => {
            let list: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
            (HashMap::new(), list)
        }
        Some(Value::Object(obj)) => {
            let mut map = HashMap::new();
            for (k, v) in obj {
                if let Value::Array(arr) = v {
                    let list: Vec<String> = arr
                        .iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect();
                    map.insert(k.clone(), list);
                }
            }
            (map, Vec::new())
        }
        _ => (HashMap::new(), Vec::new()),
    }
}
