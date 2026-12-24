//! A step's wait for a signal (D24): `await_signal` (or `human_step`) as a
//! name, the short form, or as a map, the long form.
//!
//! ```yaml
//! await_signal: manager_approval            # a person's signal
//!
//! await_signal:
//!   name: payment_result
//!   source: webhook
//!   events: [payment.succeeded, payment.failed]
//!   event_field: type
//!   correlate: {body: data.object.metadata.order_id, job_field: order_id}
//!   verify:
//!     hmac_sha256: {header: X-Signature, secret_env: PAYMENT_WEBHOOK_SECRET}
//! ```

use crate::json::Value;

/// Who sends the signal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SignalSource {
    /// A person, through the signal route (the default).
    #[default]
    Human,
    /// Another system, through the webhook routes.
    Webhook,
}

impl SignalSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            SignalSource::Human => "human",
            SignalSource::Webhook => "webhook",
        }
    }
}

/// How a webhook's request is checked: the header to read, and the
/// environment variable holding the secret (read on each request).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignalVerify {
    /// The header holds the hex HMAC-SHA256 of the raw body.
    HmacSha256 { header: String, secret_env: String },
    /// The header holds the secret itself.
    ApiKey { header: String, secret_env: String },
}

impl SignalVerify {
    pub fn header(&self) -> &str {
        match self {
            SignalVerify::HmacSha256 { header, .. } | SignalVerify::ApiKey { header, .. } => header,
        }
    }

    pub fn secret_env(&self) -> &str {
        match self {
            SignalVerify::HmacSha256 { secret_env, .. }
            | SignalVerify::ApiKey { secret_env, .. } => secret_env,
        }
    }
}

/// How a signal sent to a webhook's shared URL finds its job: the value at
/// `body` (a dotted path into the request's JSON) must equal the job's
/// `job_field`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignalCorrelate {
    pub body: String,
    /// `job_id` unless the blueprint names another field.
    pub job_field: String,
}

/// A step's wait, whichever form the blueprint gave it in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignalWait {
    pub name: String,
    pub source: SignalSource,
    /// (human) The roles one of which a caller's verified claims must hold
    /// to send the signal; empty: the engine API key is needed instead.
    pub roles: Vec<String>,
    /// (human) Lets the caller who started the job send the signal.
    pub allow_self: bool,
    /// (webhook) The events that end the wait; `[name]` when not given.
    pub events: Vec<String>,
    /// (webhook) Where the event's name is in the body; empty: the event
    /// is the wait's name.
    pub event_field: String,
    pub correlate: Option<SignalCorrelate>,
    /// (webhook) Required.
    pub verify: Option<SignalVerify>,
    /// (human) The fields a signal's data must have (D37): checked before
    /// the wait is taken, so a signal that doesn't fit answers 422 and the
    /// job keeps waiting. Empty: any data.
    pub fields: Vec<SignalField>,
}

/// A field of a person's signal (D37).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignalField {
    pub name: String,
    /// string, number, integer, boolean, object, array or any.
    pub kind: String,
    pub required: bool,
    /// The values it may take, each as JSON (`"approved"`, `3`); empty: any.
    pub values: Vec<String>,
}

const FIELD_KINDS: [&str; 7] = [
    "string", "number", "integer", "boolean", "object", "array", "any",
];

const KEYS: [&str; 9] = [
    "name",
    "source",
    "roles",
    "allow_self",
    "events",
    "event_field",
    "correlate",
    "verify",
    "fields",
];

impl SignalWait {
    /// The short form: a person's signal with this name.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..Default::default()
        }
    }

    pub fn is_webhook(&self) -> bool {
        self.source == SignalSource::Webhook
    }

    /// The events that end a webhook's wait.
    pub fn accepted_events(&self) -> Vec<String> {
        if self.events.is_empty() {
            vec![self.name.clone()]
        } else {
            self.events.clone()
        }
    }

    /// How long an early signal, or the record of one already taken, is
    /// kept: the wait's timeout, else an hour (D24, settled question 3).
    pub fn retention_secs(timeout_seconds: i32) -> u64 {
        if timeout_seconds > 0 {
            timeout_seconds as u64
        } else {
            3600
        }
    }

    /// The long form, refused as D2 refuses unknown keys: an unknown key, a
    /// key of the other kind of wait, a webhook without `verify`, or a value
    /// of the wrong type. The error names the key; the caller adds where.
    pub fn parse(v: &Value) -> Result<Self, String> {
        let Some(map) = v.as_object() else {
            return Err(
                "takes a signal name, or a map with name (and source, roles, events, verify, ...)"
                    .into(),
            );
        };
        if let Some(k) = map.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(format!("unknown key {:?} (known: {})", k, KEYS.join(", ")));
        }
        let name = match map.get("name") {
            Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
            _ => return Err("needs a name (name: manager_approval)".into()),
        };
        let source = match map.get("source") {
            None | Some(Value::Null) => SignalSource::Human,
            Some(Value::String(s)) if s == "human" => SignalSource::Human,
            Some(Value::String(s)) if s == "webhook" => SignalSource::Webhook,
            Some(other) => {
                return Err(format!(
                    "source must be human or webhook, not {}",
                    other.to_display_string()
                ))
            }
        };
        let wait = Self {
            name,
            roles: string_list(map.get("roles"), "roles")?,
            allow_self: match map.get("allow_self") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("allow_self must be true or false".into()),
            },
            events: string_list(map.get("events"), "events")?,
            event_field: match map.get("event_field") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
                Some(_) => return Err("event_field must be a body path (event_field: type)".into()),
            },
            correlate: match map.get("correlate") {
                None | Some(Value::Null) => None,
                Some(c) => Some(parse_correlate(c)?),
            },
            verify: match map.get("verify") {
                None | Some(Value::Null) => None,
                Some(c) => Some(parse_verify(c)?),
            },
            fields: match map.get("fields") {
                None | Some(Value::Null) => Vec::new(),
                Some(f) => parse_fields(f)?,
            },
            source,
        };

        let present = |k: &str| map.get(k).is_some_and(|v| !v.is_null());
        let wrong_kind: Vec<&str> = match wait.source {
            SignalSource::Human => ["events", "event_field", "correlate", "verify"]
                .into_iter()
                .filter(|k| present(k))
                .collect(),
            SignalSource::Webhook => ["roles", "allow_self", "fields"]
                .into_iter()
                .filter(|k| present(k))
                .collect(),
        };
        if !wrong_kind.is_empty() {
            return Err(format!(
                "{} {} only for a {} wait (source: {})",
                wrong_kind.join(", "),
                if wrong_kind.len() == 1 { "is" } else { "are" },
                match wait.source {
                    SignalSource::Human => "webhook",
                    SignalSource::Webhook => "person's",
                },
                match wait.source {
                    SignalSource::Human => "webhook",
                    SignalSource::Webhook => "human",
                },
            ));
        }
        if wait.is_webhook() && wait.verify.is_none() {
            return Err("a webhook wait needs verify (hmac_sha256 or api_key, with header and secret_env), so nobody else can end it".into());
        }
        Ok(wait)
    }

    /// Whether a signal's data fits the wait's `fields` (D37): each
    /// required field is there, each field has its type (and one of its
    /// values), and no other field is sent. `signal` (the name, when the
    /// body carries it) is not data. The error lists every problem.
    pub fn check_data(&self, data: &crate::json::ValueMap) -> Result<(), String> {
        if self.fields.is_empty() {
            return Ok(());
        }
        let mut problems = Vec::new();
        for f in &self.fields {
            match data.get(&f.name) {
                None | Some(Value::Null) => {
                    if f.required {
                        problems.push(format!("{} is missing", f.name));
                    }
                }
                Some(v) => {
                    if !kind_fits(&f.kind, v) {
                        problems.push(format!("{} must be {}", f.name, a_kind(&f.kind)));
                    } else if !f.values.is_empty() && !f.values.iter().any(|x| same_value(x, v)) {
                        problems.push(format!("{} must be one of {}", f.name, f.values.join(", ")));
                    }
                }
            }
        }
        for k in data.keys() {
            if k != "signal" && !self.fields.iter().any(|f| &f.name == k) {
                problems.push(format!(
                    "{} is not a field of this signal (fields: {})",
                    k,
                    self.fields
                        .iter()
                        .map(|f| f.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }
}

/// `fields: {approved: boolean, note: string?}`, or the long form
/// `{approved: {type: boolean, required: true, enum: [...]}}`. A type ending
/// in `?` is optional; every other field is required.
fn parse_fields(v: &Value) -> Result<Vec<SignalField>, String> {
    let Some(map) = v.as_object() else {
        return Err(
            "fields must be a map of field names to types (fields: {approved: boolean})".into(),
        );
    };
    if map.is_empty() {
        return Err("fields needs at least one field".into());
    }
    let kind_of = |name: &str, t: &str| -> Result<(String, bool), String> {
        let (t, optional) = match t.trim().strip_suffix('?') {
            Some(base) => (base.trim(), true),
            None => (t.trim(), false),
        };
        let t = t.to_lowercase();
        if FIELD_KINDS.contains(&t.as_str()) {
            Ok((t, !optional))
        } else {
            Err(format!(
                "fields.{}: unknown type {:?} (known: {})",
                name,
                t,
                FIELD_KINDS.join(", ")
            ))
        }
    };
    let mut fields = Vec::new();
    for (name, spec) in map.iter() {
        let field = match spec {
            Value::String(t) => {
                let (kind, required) = kind_of(name, t)?;
                SignalField {
                    name: name.clone(),
                    kind,
                    required,
                    values: Vec::new(),
                }
            }
            Value::Object(m) => {
                if let Some(k) = m
                    .keys()
                    .find(|k| !["type", "required", "enum"].contains(&k.as_str()))
                {
                    return Err(format!(
                        "fields.{}: unknown key {:?} (known: type, required, enum)",
                        name, k
                    ));
                }
                let (kind, mut required) = match m.get("type") {
                    Some(Value::String(t)) => kind_of(name, t)?,
                    None | Some(Value::Null) => ("any".to_string(), true),
                    Some(_) => return Err(format!("fields.{}: type must be a name", name)),
                };
                match m.get("required") {
                    None | Some(Value::Null) => {}
                    Some(Value::Bool(b)) => required = *b,
                    Some(_) => {
                        return Err(format!("fields.{}: required must be true or false", name))
                    }
                }
                let values = match m.get("enum") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(items)) if !items.is_empty() => {
                        let mut out = Vec::new();
                        for i in items {
                            if !kind_fits(&kind, i) {
                                return Err(format!(
                                    "fields.{}: enum value {} isn't {}",
                                    name,
                                    i.to_json_string(),
                                    a_kind(&kind)
                                ));
                            }
                            out.push(i.to_json_string());
                        }
                        out
                    }
                    Some(_) => {
                        return Err(format!("fields.{}: enum must be a list of values", name))
                    }
                };
                SignalField {
                    name: name.clone(),
                    kind,
                    required,
                    values,
                }
            }
            _ => {
                return Err(format!(
                    "fields.{}: give a type (boolean, string?, ...) or a map with type",
                    name
                ))
            }
        };
        fields.push(field);
    }
    Ok(fields)
}

fn kind_fits(kind: &str, v: &Value) -> bool {
    match kind {
        "string" => matches!(v, Value::String(_)),
        "number" => matches!(v, Value::Int(_) | Value::Float(_)),
        "integer" => match v {
            Value::Int(_) => true,
            Value::Float(f) => f.fract() == 0.0,
            _ => false,
        },
        "boolean" => matches!(v, Value::Bool(_)),
        "object" => matches!(v, Value::Object(_)),
        "array" => matches!(v, Value::Array(_)),
        _ => true,
    }
}

fn a_kind(kind: &str) -> String {
    match kind {
        "integer" | "object" | "array" | "any" => format!("an {}", kind),
        _ => format!("a {}", kind),
    }
}

/// An enum value (as JSON) and a sent value: numbers by value, the rest by
/// their JSON.
fn same_value(json: &str, v: &Value) -> bool {
    let Ok(a) = Value::parse_json(json) else {
        return false;
    };
    match (&a, v) {
        (Value::Int(_) | Value::Float(_), Value::Int(_) | Value::Float(_)) => {
            a.is_numeric_value() == v.is_numeric_value()
        }
        _ => json == v.to_json_string(),
    }
}

fn string_list(v: Option<&Value>, key: &str) -> Result<Vec<String>, String> {
    match v {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) if !items.is_empty() => items
            .iter()
            .map(|i| match i {
                Value::String(s) if !s.trim().is_empty() => Ok(s.trim().to_string()),
                _ => Err(format!("{} must be a list of names", key)),
            })
            .collect(),
        Some(_) => Err(format!("{} must be a list of names ({}: [a, b])", key, key)),
    }
}

fn nonempty_str(map: &crate::json::ValueMap, key: &str, what: &str) -> Result<String, String> {
    match map.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        _ => Err(format!("{} needs {}", what, key)),
    }
}

fn parse_correlate(v: &Value) -> Result<SignalCorrelate, String> {
    let Some(map) = v.as_object() else {
        return Err(
            "correlate must be a map: {body: <body path>, job_field: <job data field>}".into(),
        );
    };
    if let Some(k) = map.keys().find(|k| *k != "body" && *k != "job_field") {
        return Err(format!(
            "unknown key {:?} in correlate (known: body, job_field)",
            k
        ));
    }
    let body = nonempty_str(map, "body", "correlate")?;
    let job_field = match map.get("job_field") {
        None | Some(Value::Null) => "job_id".to_string(),
        Some(_) => nonempty_str(map, "job_field", "correlate")?,
    };
    Ok(SignalCorrelate { body, job_field })
}

fn parse_verify(v: &Value) -> Result<SignalVerify, String> {
    let Some(map) = v.as_object() else {
        return Err("verify must be a map: {hmac_sha256: {header, secret_env}} or {api_key: {header, secret_env}}".into());
    };
    if map.len() != 1 {
        return Err("verify takes one of hmac_sha256 or api_key".into());
    }
    let (kind, spec) = map.iter().next().expect("one entry");
    let Some(spec) = spec.as_object() else {
        return Err(format!(
            "verify.{} must be a map: {{header, secret_env}}",
            kind
        ));
    };
    if let Some(k) = spec.keys().find(|k| *k != "header" && *k != "secret_env") {
        return Err(format!(
            "unknown key {:?} in verify.{} (known: header, secret_env)",
            k, kind
        ));
    }
    let what = format!("verify.{}", kind);
    let header = nonempty_str(spec, "header", &what)?;
    let secret_env = nonempty_str(spec, "secret_env", &what)?;
    match kind.as_str() {
        "hmac_sha256" => Ok(SignalVerify::HmacSha256 { header, secret_env }),
        "api_key" => Ok(SignalVerify::ApiKey { header, secret_env }),
        other => Err(format!(
            "unknown key {:?} in verify (known: hmac_sha256, api_key)",
            other
        )),
    }
}

/// A webhook's signal, verified and read by the route (D24), for the
/// engine to deliver.
#[derive(Clone, Debug)]
pub struct WebhookDelivery {
    pub workflow_name: String,
    /// The step that waits, and its wait.
    pub step_id: String,
    pub wait: SignalWait,
    /// The wait step's `timeout_seconds`, for how long an early signal is
    /// kept.
    pub timeout_seconds: i32,
    /// The job's own URL names the job.
    pub job_id: Option<String>,
    /// The shared URL's `correlate` value.
    pub correlation: Option<String>,
    /// The event, which becomes the signal's `name`.
    pub event: String,
    /// The parsed body, the signal's `data`.
    pub data: crate::json::ValueMap,
}

/// What became of a webhook's signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebhookOutcome {
    /// It took the job's wait; the job resumes in the background.
    Accepted { job_id: String },
    /// No job waits for it yet: it is kept until one does (an early signal).
    Kept,
    /// The wait it is for was already taken, or timed out.
    AlreadyReceived,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_parse_short_and_long_forms_and_refuse_mistakes() {
        let w = SignalWait::parse(
            &parse(r#"{"name": "ok", "fields": {"approved": "boolean", "note": "string?", "n": {"type": "integer", "enum": [1, 2]}}}"#)
                .unwrap(),
        )
        .unwrap();
        let by = |n: &str| w.fields.iter().find(|f| f.name == n).unwrap().clone();
        assert!(by("approved").required);
        assert!(!by("note").required);
        assert_eq!(by("n").values, vec!["1", "2"]);
        assert!(w
            .check_data(&crate::json::parse_json_object(r#"{"approved": true, "n": 2.0}"#).unwrap())
            .is_ok());
        assert!(w
            .check_data(&crate::json::parse_json_object(r#"{"approved": true, "n": 3}"#).unwrap())
            .is_err());
        assert!(w
            .check_data(
                &crate::json::parse_json_object(r#"{"approved": true, "n": 1, "signal": "ok"}"#)
                    .unwrap()
            )
            .is_ok());
        for (src, says) in [
            (
                r#"{"name": "a", "fields": {"x": "bool"}}"#,
                "unknown type \"bool\"",
            ),
            (
                r#"{"name": "a", "fields": {"x": {"type": "string", "max": 3}}}"#,
                "unknown key \"max\"",
            ),
            (
                r#"{"name": "a", "fields": {"x": {"type": "boolean", "enum": ["yes"]}}}"#,
                "enum value \"yes\" isn't a boolean",
            ),
            (r#"{"name": "a", "fields": {}}"#, "at least one field"),
            (
                r#"{"name": "a", "source": "webhook", "verify": {"api_key": {"header": "X-K", "secret_env": "K"}}, "fields": {"x": "string"}}"#,
                "fields is only for a person's wait",
            ),
        ] {
            let err = SignalWait::parse(&parse(src).unwrap()).unwrap_err();
            assert!(err.contains(says), "{src}: {err}");
        }
    }
    use crate::json::parse;

    fn wait(json: &str) -> Result<SignalWait, String> {
        SignalWait::parse(&parse(json).unwrap())
    }

    #[test]
    fn the_long_form_reads_each_key() {
        let w = wait(
            r#"{"name": "payment_result", "source": "webhook",
                "events": ["payment.succeeded", "payment.failed"], "event_field": "type",
                "correlate": {"body": "data.order_id", "job_field": "order_id"},
                "verify": {"hmac_sha256": {"header": "X-Signature", "secret_env": "S"}}}"#,
        )
        .unwrap();
        assert!(w.is_webhook());
        assert_eq!(
            w.accepted_events(),
            vec!["payment.succeeded", "payment.failed"]
        );
        assert_eq!(w.correlate.unwrap().job_field, "order_id");
        assert_eq!(
            w.verify,
            Some(SignalVerify::HmacSha256 {
                header: "X-Signature".into(),
                secret_env: "S".into()
            })
        );

        let h = wait(r#"{"name": "ok", "roles": ["finance"], "allow_self": true}"#).unwrap();
        assert_eq!(h.source, SignalSource::Human);
        assert_eq!(h.roles, vec!["finance"]);
        assert!(h.allow_self);
        assert_eq!(
            wait(r#"{"name": "c", "source": "webhook", "verify": {"api_key": {"header": "K", "secret_env": "E"}}, "correlate": {"body": "ref"}}"#)
                .unwrap()
                .correlate
                .unwrap()
                .job_field,
            "job_id"
        );
    }

    #[test]
    fn the_long_form_refuses_what_it_cannot_honour() {
        for (json, says) in [
            (
                r#"{"name": "a", "sorce": "human"}"#,
                "unknown key \"sorce\"",
            ),
            (r#"{"source": "human"}"#, "needs a name"),
            (r#"{"name": "a", "source": "email"}"#, "source must be"),
            (r#"{"name": "a", "source": "webhook"}"#, "needs verify"),
            (
                r#"{"name": "a", "events": ["x"]}"#,
                "events is only for a webhook wait",
            ),
            (
                r#"{"name": "a", "source": "webhook", "roles": ["r"], "verify": {"api_key": {"header": "K", "secret_env": "E"}}}"#,
                "roles is only for a person's wait",
            ),
            (
                r#"{"name": "a", "roles": "finance"}"#,
                "roles must be a list",
            ),
            (
                r#"{"name": "a", "allow_self": "yes"}"#,
                "allow_self must be",
            ),
            (
                r#"{"name": "a", "source": "webhook", "verify": {"api_key": {"header": "K"}}}"#,
                "verify.api_key needs secret_env",
            ),
            (
                r#"{"name": "a", "source": "webhook", "verify": {"md5": {"header": "K", "secret_env": "E"}}}"#,
                "unknown key \"md5\" in verify",
            ),
            (
                r#"{"name": "a", "source": "webhook", "verify": {"api_key": {"header": "K", "secret_env": "E"}}, "correlate": {"job_field": "x"}}"#,
                "correlate needs body",
            ),
            (r#"["a"]"#, "takes a signal name"),
        ] {
            let err = wait(json).unwrap_err();
            assert!(err.contains(says), "{}: {}", json, err);
        }
    }
}
