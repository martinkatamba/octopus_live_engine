//! Files a route takes (decisions D43, D45).
//!
//! A route with `files:` takes `multipart/form-data`. Each file it takes is
//! put in the job's data as a descriptor, never as bytes:
//!
//! ```json
//! {"id": "...", "filename": "cat.png", "content_type": "image/png",
//!  "size": 48213, "sha256": "..."}
//! ```
//!
//! so the job store, the traces, the visualizer and replays hold what was
//! uploaded, not the file. An activity reads the bytes with [`file_bytes`]
//! or opens [`file_path`]. The bytes are kept in a private temporary
//! directory, in this process, for the file's `keep` (an hour by default),
//! until [`discard_file`], or until the engine that took them closes: a job
//! that resumes later than that, or in another process, finds the file gone
//! ([`UPLOAD_GONE`], a 410 that isn't retried).
//!
//! The host reads the request's body and hands it over whole
//! ([`crate::Engine::call_route_upload`]); [`body_cap`] says how much it may
//! read first. These rules are Python's (`octopus_live.uploads`), message for
//! message.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::crypto::{constant_time_eq, random_bytes, sha256};
use crate::json::{Value, ValueMap};

/// The error an activity gets when the file a descriptor names isn't kept
/// any more, in the core's `[types:code] message` form: a 410, not retried.
pub const UPLOAD_GONE: &str = "UploadGone";

const DEFAULT_MAX_SIZE: u64 = 10 * 1024 * 1024;
const DEFAULT_MAX_COUNT: u32 = 10;
const DEFAULT_KEEP_SECS: f64 = 3600.0;
/// Room for a body's text fields and its parts' headers, past its files.
const FORM_ROOM: u64 = 1024 * 1024;

const FILE_KEYS: [&str; 7] = [
    "name",
    "max_size",
    "types",
    "required",
    "multiple",
    "max_count",
    "keep",
];
const DATA_KEYS: [&str; 3] = ["job_id", "client_ip", "client_host"];

/// A file a route takes (`files:`).
#[derive(Clone, Debug, PartialEq)]
pub struct FileSpec {
    /// The form field it arrives in, and its key in the job's data.
    pub name: String,
    /// Bytes, for each file.
    pub max_size: u64,
    /// Media types (`image/png`, `image/*`), lower case; empty takes any.
    pub types: Vec<String>,
    pub required: bool,
    /// Several files under the name: the data holds a list.
    pub multiple: bool,
    /// With `multiple`, how many.
    pub max_count: u32,
    /// How long the bytes are kept, in seconds.
    pub keep_secs: f64,
}

impl FileSpec {
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_string(),
            max_size: DEFAULT_MAX_SIZE,
            types: Vec::new(),
            required: true,
            multiple: false,
            max_count: DEFAULT_MAX_COUNT,
            keep_secs: DEFAULT_KEEP_SECS,
        }
    }

    /// As the host's API docs describe it.
    pub fn to_value(&self) -> Value {
        let mut m = ValueMap::new();
        m.insert("name".into(), Value::from(self.name.as_str()));
        m.insert("max_size".into(), Value::Int(self.max_size as i64));
        m.insert(
            "types".into(),
            Value::Array(self.types.iter().map(|t| Value::from(t.as_str())).collect()),
        );
        m.insert("required".into(), Value::Bool(self.required));
        m.insert("multiple".into(), Value::Bool(self.multiple));
        m.insert("max_count".into(), Value::Int(self.max_count as i64));
        m.insert("keep".into(), Value::Float(self.keep_secs));
        m.insert("description".into(), Value::from(self.describe().as_str()));
        Value::Object(m)
    }

    /// What the file picker in the API docs says: "Takes image/png or
    /// image/jpeg, up to 5 MB."
    pub fn describe(&self) -> String {
        let taken = match self.types.len() {
            0 => "any type".to_string(),
            1 => self.types[0].clone(),
            n => format!(
                "{} or {}",
                self.types[..n - 1].join(", "),
                self.types[n - 1]
            ),
        };
        let size = readable_size(self.max_size);
        if self.multiple {
            format!(
                "Takes up to {} files: {}, up to {} each.",
                self.max_count, taken, size
            )
        } else {
            format!("Takes {}, up to {}.", taken, size)
        }
    }
}

/// `max_size` as the blueprint would say it: 5 MB, 512 KB, 1500 bytes.
pub fn readable_size(n: u64) -> String {
    for (unit, factor) in [("GB", 1u64 << 30), ("MB", 1 << 20), ("KB", 1 << 10)] {
        if n >= factor && n.is_multiple_of(factor) {
            return format!("{} {}", n / factor, unit);
        }
    }
    format!("{} bytes", n)
}

/// What a route's body may hold: each file at its largest, plus 1 MB for the
/// text fields and the parts' headers. A host refuses a longer
/// `Content-Length` before it reads the body.
pub fn body_cap(files: &[FileSpec]) -> u64 {
    files
        .iter()
        .map(|f| {
            f.max_size
                .saturating_mul(if f.multiple { f.max_count as u64 } else { 1 })
        })
        .fold(FORM_ROOM, u64::saturating_add)
}

/// The route's request body, for the API docs (OpenAPI 3): a
/// `multipart/form-data` form with a file picker for each file, saying the
/// types and size it takes, its types in the body's `encoding`, and the
/// input model's fields when `model` is a schema with plain ones (no
/// `$defs`).
pub fn openapi_request_body(files: &[FileSpec], model: Option<&Value>) -> Value {
    let mut properties = ValueMap::new();
    let mut required: Vec<Value> = Vec::new();
    let mut encoding = ValueMap::new();
    if let Some(schema) = model.and_then(Value::as_object) {
        if !schema.contains_key("$defs") {
            if let Some(Value::Object(p)) = schema.get("properties") {
                for (k, v) in p.iter() {
                    properties.insert(k.clone(), v.clone());
                }
            }
            if let Some(Value::Array(r)) = schema.get("required") {
                required.extend(r.iter().cloned());
            }
        }
    }
    for f in files {
        let one = || {
            let mut m = ValueMap::new();
            m.insert("type".into(), Value::from("string"));
            m.insert("format".into(), Value::from("binary"));
            m
        };
        let prop = if f.multiple {
            let mut m = ValueMap::new();
            m.insert("type".into(), Value::from("array"));
            m.insert("items".into(), Value::Object(one()));
            m.insert("maxItems".into(), Value::Int(f.max_count as i64));
            m.insert("description".into(), Value::from(f.describe()));
            m
        } else {
            let mut m = one();
            m.insert("description".into(), Value::from(f.describe()));
            m
        };
        properties.insert(f.name.clone(), Value::Object(prop));
        if !f.types.is_empty() {
            let mut e = ValueMap::new();
            e.insert("contentType".into(), Value::from(f.types.join(", ")));
            encoding.insert(f.name.clone(), Value::Object(e));
        }
        if f.required {
            required.push(Value::from(f.name.as_str()));
        }
    }
    let mut schema = ValueMap::new();
    schema.insert("type".into(), Value::from("object"));
    schema.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        schema.insert("required".into(), Value::Array(required));
    }
    let mut media = ValueMap::new();
    media.insert("schema".into(), Value::Object(schema));
    if !encoding.is_empty() {
        media.insert("encoding".into(), Value::Object(encoding));
    }
    let mut content = ValueMap::new();
    content.insert("multipart/form-data".into(), Value::Object(media));
    let mut body = ValueMap::new();
    body.insert("required".into(), Value::Bool(true));
    body.insert("content".into(), Value::Object(content));
    Value::Object(body)
}

// --- The blueprint ---------------------------------------------------------

fn shown(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{}'", s),
        other => other.to_json_string(),
    }
}

/// A number and its unit, as `2MB`, `1.5 MB` or `30m` say them.
fn number_and_unit(s: &str) -> Option<(f64, String)> {
    let s = s.trim();
    let end = s
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(end);
    let mut parts = num.split('.');
    let whole = parts.next()?;
    let frac = parts.next();
    if whole.is_empty() || parts.next().is_some() || frac.is_some_and(|f| f.is_empty()) {
        return None;
    }
    if !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.unwrap_or("0").bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((num.parse().ok()?, unit.trim().to_string()))
}

/// `max_size`: a number of bytes, or a number with KB, MB or GB (1024s;
/// KiB, MiB and GiB say the same).
pub fn parse_size(v: &Value, at: &str) -> Result<u64, String> {
    let bad = || {
        format!(
            "{}: max_size must be bytes or a size such as 5MB, got {}",
            at,
            shown(v)
        )
    };
    let n: f64 = match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        Value::String(s) => {
            let (n, unit) = number_and_unit(s).ok_or_else(bad)?;
            let factor = match unit.to_ascii_uppercase().replace('I', "").as_str() {
                "" | "B" => 1u64,
                "KB" => 1 << 10,
                "MB" => 1 << 20,
                "GB" => 1 << 30,
                _ => return Err(bad()),
            };
            n * factor as f64
        }
        _ => return Err(bad()),
    };
    let n = n.trunc();
    if n <= 0.0 {
        return Err(format!(
            "{}: max_size must be more than 0, got {}",
            at,
            shown(v)
        ));
    }
    Ok(n as u64)
}

/// `keep`: seconds, or a number with s, m or h.
pub fn parse_duration(v: &Value, at: &str) -> Result<f64, String> {
    let bad = || {
        format!(
            "{}: keep must be seconds or a time such as 30m, got {}",
            at,
            shown(v)
        )
    };
    let n = match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        Value::String(s) => {
            let (n, unit) = number_and_unit(s).ok_or_else(bad)?;
            n * match unit.to_ascii_lowercase().as_str() {
                "" | "s" => 1.0,
                "m" => 60.0,
                "h" => 3600.0,
                _ => return Err(bad()),
            }
        }
        _ => return Err(bad()),
    };
    if n <= 0.0 {
        return Err(format!(
            "{}: keep must be more than 0, got {}",
            at,
            shown(v)
        ));
    }
    Ok(n)
}

fn media_type_ok(t: &str) -> bool {
    let mut parts = t.split('/');
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if !a.is_empty() && !b.is_empty())
}

/// A route's `files:`. A mistake is refused, never ignored: an ignored limit
/// would take any file. `method` is the route's, upper case (POST when the
/// blueprint leaves it out).
pub fn parse_files(raw: Option<&Value>, at: &str, method: &str) -> Result<Vec<FileSpec>, String> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = raw.as_array() else {
        return Err(format!(
            "{}: files must be a list of the files the route takes",
            at
        ));
    };
    if !items.is_empty() && !matches!(method, "POST" | "PUT" | "PATCH") {
        return Err(format!(
            "{}: only a POST, PUT or PATCH route takes files",
            at
        ));
    }
    let mut specs: Vec<FileSpec> = Vec::new();
    for item in items {
        let owned;
        let map = match item {
            Value::String(name) => {
                owned = ValueMap::from_iter([("name".to_string(), Value::from(name.as_str()))]);
                &owned
            }
            Value::Object(m) => m,
            _ => return Err(format!("{}: each file is a name, or a map with `name`", at)),
        };
        if let Some(k) = map.keys().find(|k| !FILE_KEYS.contains(&k.as_str())) {
            return Err(format!(
                "{}: unknown key '{}' on a file; a file takes {}",
                at,
                k,
                FILE_KEYS.join(", ")
            ));
        }
        let name = match map.get("name") {
            Some(Value::String(n)) if !n.trim().is_empty() => n.clone(),
            _ => {
                return Err(format!(
                    "{}: each file needs a `name`, the form field it arrives in",
                    at
                ))
            }
        };
        let at = format!("{}, file '{}'", at, name);
        if name.starts_with('_') || DATA_KEYS.contains(&name.as_str()) {
            return Err(format!(
                "{}: the engine sets that name in the job's data; name the file another way",
                at
            ));
        }
        if specs.iter().any(|s| s.name == name) {
            return Err(format!(
                "{}: a route takes each file name once; use `multiple: true` for several",
                at
            ));
        }
        let mut spec = FileSpec::named(&name);
        let types: Vec<Value> = match map.get("types") {
            None => Vec::new(),
            Some(Value::String(t)) => vec![Value::from(t.as_str())],
            Some(Value::Array(a)) => a.clone(),
            Some(_) => vec![Value::Null],
        };
        for t in &types {
            match t {
                Value::String(t) if media_type_ok(t) => {
                    spec.types.push(t.trim().to_ascii_lowercase())
                }
                _ => {
                    return Err(format!(
                        "{}: types must be media types such as image/png or image/*",
                        at
                    ))
                }
            }
        }
        for key in ["required", "multiple"] {
            match map.get(key) {
                None | Some(Value::Bool(_)) => {}
                Some(_) => return Err(format!("{}: {} must be true or false", at, key)),
            }
        }
        spec.required = map.get("required").and_then(Value::as_bool).unwrap_or(true);
        spec.multiple = map
            .get("multiple")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if map.contains_key("max_count") && !spec.multiple {
            return Err(format!("{}: max_count needs `multiple: true`", at));
        }
        if let Some(c) = map.get("max_count") {
            match c {
                Value::Int(n) if *n >= 1 && *n <= u32::MAX as i64 => spec.max_count = *n as u32,
                _ => {
                    return Err(format!(
                        "{}: max_count must be a whole number, 1 or more",
                        at
                    ))
                }
            }
        }
        if let Some(v) = map.get("max_size") {
            spec.max_size = parse_size(v, &at)?;
        }
        if let Some(v) = map.get("keep") {
            spec.keep_secs = parse_duration(v, &at)?;
        }
        specs.push(spec);
    }
    Ok(specs)
}

/// Whether a part's declared type is one of `types` (`image/png`, or
/// `image/*`). The type is what the client says; the bytes aren't checked.
pub fn type_allowed(content_type: &str, types: &[String]) -> bool {
    if types.is_empty() {
        return true;
    }
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    types.iter().any(|t| {
        let t = t.trim().to_ascii_lowercase();
        t == ct || t == "*/*" || (t.ends_with("/*") && ct.starts_with(&t[..t.len() - 1]))
    })
}

// --- multipart/form-data ---------------------------------------------------

/// One part of a `multipart/form-data` body.
#[derive(Clone, Debug, PartialEq)]
pub struct Part<'a> {
    pub name: String,
    /// Set for a file, even an empty one; a text field has none.
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub data: &'a [u8],
}

/// The parameters of a header value, `form-data; name="a"; filename="b"`,
/// lower-cased names, values unquoted.
fn header_params(value: &str) -> (String, BTreeMap<String, String>) {
    let mut params = BTreeMap::new();
    let first_end = value.find(';').unwrap_or(value.len());
    let first = value[..first_end].trim().to_ascii_lowercase();
    let mut rest = &value[first_end..];
    while let Some(r) = rest.strip_prefix(';') {
        let r = r.trim_start();
        let Some(eq) = r.find('=') else { break };
        let key = r[..eq].trim().to_ascii_lowercase();
        let after = &r[eq + 1..];
        let (val, next) = if let Some(q) = after.strip_prefix('"') {
            let mut out = String::new();
            let mut end = q.len();
            let mut esc = false;
            for (i, c) in q.char_indices() {
                if esc {
                    out.push(c);
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    end = i;
                    break;
                } else {
                    out.push(c);
                }
            }
            let tail = &q[(end + 1).min(q.len())..];
            let next = tail.find(';').map(|i| &tail[i..]).unwrap_or("");
            (out, next)
        } else {
            let end = after.find(';').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        params.insert(key, val);
        rest = next;
    }
    (first, params)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let pair = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = pair.and_then(|p| u8::from_str_radix(p, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The boundary a `multipart/form-data` content type names.
pub fn boundary(content_type: &str) -> Option<String> {
    let (kind, params) = header_params(content_type);
    if kind != "multipart/form-data" {
        return None;
    }
    params
        .get("boundary")
        .filter(|b| !b.is_empty() && b.len() <= 200)
        .cloned()
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() {
        return None;
    }
    let first = needle[0];
    let mut i = from;
    while i + needle.len() <= hay.len() {
        match hay[i..hay.len() - needle.len() + 1]
            .iter()
            .position(|&b| b == first)
        {
            None => return None,
            Some(p) => {
                i += p;
                if &hay[i..i + needle.len()] == needle {
                    return Some(i);
                }
                i += 1;
            }
        }
    }
    None
}

/// A `multipart/form-data` body that doesn't parse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformed;

/// The parts of a `multipart/form-data` body. Err for a body that doesn't
/// parse: no first boundary, a part without headers or a name, or no
/// closing boundary.
pub fn parse_multipart<'a>(body: &'a [u8], boundary: &str) -> Result<Vec<Part<'a>>, Malformed> {
    let delim = format!("--{}", boundary).into_bytes();
    let next_delim = format!("\r\n--{}", boundary).into_bytes();
    // The first boundary, at the start or after a preamble line.
    let mut pos = if body.starts_with(&delim) {
        0
    } else {
        find(body, &next_delim, 0).ok_or(Malformed)? + 2
    };
    let mut parts = Vec::new();
    loop {
        pos += delim.len();
        if body[pos..].starts_with(b"--") {
            return Ok(parts);
        }
        // Transport padding, then the line's end.
        while pos < body.len() && (body[pos] == b' ' || body[pos] == b'\t') {
            pos += 1;
        }
        if !body[pos..].starts_with(b"\r\n") {
            return Err(Malformed);
        }
        pos += 2;
        let head_end = find(body, b"\r\n\r\n", pos).ok_or(Malformed)?;
        let head = std::str::from_utf8(&body[pos..head_end]).map_err(|_| Malformed)?;
        let data_start = head_end + 4;
        let data_end = find(body, &next_delim, head_end + 2).ok_or(Malformed)?;
        let data = if data_end >= data_start {
            &body[data_start..data_end]
        } else {
            &body[data_start..data_start]
        };
        let mut name = None;
        let mut filename = None;
        let mut content_type = None;
        for line in head.split("\r\n") {
            let Some((k, v)) = line.split_once(':') else {
                return Err(Malformed);
            };
            match k.trim().to_ascii_lowercase().as_str() {
                "content-disposition" => {
                    let (kind, params) = header_params(v);
                    if kind != "form-data" {
                        return Err(Malformed);
                    }
                    name = params.get("name").cloned();
                    filename = params
                        .get("filename*")
                        .and_then(|f| f.split_once("''").map(|(_, enc)| percent_decode(enc)))
                        .or_else(|| params.get("filename").cloned());
                }
                "content-type" => content_type = Some(v.trim().to_string()),
                _ => {}
            }
        }
        parts.push(Part {
            name: name.ok_or(Malformed)?,
            filename,
            content_type,
            data,
        });
        pos = data_end + 2;
    }
}

// --- The store -------------------------------------------------------------

struct Entry {
    path: PathBuf,
    owner: String,
    sha256: String,
    expires: Instant,
}

#[derive(Default)]
struct Store {
    dir: Option<PathBuf>,
    entries: BTreeMap<String, Entry>,
}

/// The uploads of every engine in this process, by ID.
static STORE: Mutex<Store> = Mutex::new(Store {
    dir: None,
    entries: BTreeMap::new(),
});

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn store() -> std::sync::MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    fn sweep(&mut self) {
        let now = Instant::now();
        let gone: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| e.expires <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for k in gone {
            if let Some(e) = self.entries.remove(&k) {
                let _ = fs::remove_file(&e.path);
            }
        }
    }

    /// The private directory, made on first use: only this user can list it.
    fn directory(&mut self) -> std::io::Result<PathBuf> {
        if let Some(d) = &self.dir {
            if d.is_dir() {
                return Ok(d.clone());
            }
        }
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let dir = base.join(format!("octopus-uploads-{}", hex(&random_bytes(8))));
            let mut b = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            match b.create(&dir) {
                Ok(()) => {
                    self.dir = Some(dir.clone());
                    return Ok(dir);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other(
            "no free name for the uploads directory",
        ))
    }
}

fn create_private(path: &Path) -> std::io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// Keeps a file's bytes for `keep_secs` and returns its descriptor.
pub fn save(
    owner: &str,
    data: &[u8],
    filename: &str,
    content_type: &str,
    keep_secs: f64,
) -> Result<Value, String> {
    let id = hex(&random_bytes(16));
    let path = {
        let mut s = store();
        s.sweep();
        s.directory()
            .map_err(|e| format!("can't keep the upload: {}", e))?
            .join(&id)
    };
    let write = || -> std::io::Result<()> {
        let mut f = create_private(&path)?;
        f.write_all(data)?;
        f.flush()
    };
    if let Err(e) = write() {
        let _ = fs::remove_file(&path);
        return Err(format!("can't keep the upload: {}", e));
    }
    let sha = hex(&sha256(data));
    let keep = Duration::try_from_secs_f64(keep_secs).unwrap_or(Duration::from_secs(86_400 * 365));
    let now = Instant::now();
    store().entries.insert(
        id.clone(),
        Entry {
            path,
            owner: owner.to_string(),
            sha256: sha.clone(),
            expires: now
                .checked_add(keep)
                .unwrap_or(now + Duration::from_secs(86_400 * 365)),
        },
    );
    let mut d = ValueMap::new();
    d.insert("id".into(), Value::from(id.as_str()));
    d.insert("filename".into(), Value::from(filename));
    d.insert("content_type".into(), Value::from(content_type));
    d.insert("size".into(), Value::Int(data.len() as i64));
    d.insert("sha256".into(), Value::from(sha.as_str()));
    Ok(Value::Object(d))
}

fn descriptor_fields(descriptor: &Value) -> (String, String, String) {
    let s = |k: &str| {
        descriptor
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    (s("id"), s("sha256"), s("filename"))
}

fn gone(filename: &str) -> String {
    format!(
        "[{},LookupError:410] the uploaded file '{}' isn't kept any more: its `keep` ran out, the engine closed, it was discarded, or it was uploaded to another process",
        UPLOAD_GONE, filename
    )
}

fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Where the file a descriptor names is kept. The descriptor must carry the
/// file's `sha256` as well as its `id`, so one made up from an ID alone reads
/// nothing. Err is `[UploadGone,LookupError:410] ...`: an activity that
/// returns it fails with 410, which isn't retried.
pub fn file_path(descriptor: &Value) -> Result<PathBuf, String> {
    let (id, sha, filename) = descriptor_fields(descriptor);
    let mut s = store();
    s.sweep();
    match s.entries.get(&id) {
        Some(e)
            if is_id(&id)
                && !sha.is_empty()
                && constant_time_eq(sha.as_bytes(), e.sha256.as_bytes()) =>
        {
            Ok(e.path.clone())
        }
        _ => Err(gone(&filename)),
    }
}

/// The bytes of the file a descriptor names (see [`file_path`]).
pub fn file_bytes(descriptor: &Value) -> Result<Vec<u8>, String> {
    let path = file_path(descriptor)?;
    let (_, _, filename) = descriptor_fields(descriptor);
    fs::read(&path).map_err(|_| gone(&filename))
}

/// Lets go of a file now, instead of when its `keep` runs out. A file that's
/// gone already is no error.
pub fn discard_file(descriptor: &Value) {
    let (id, _, _) = descriptor_fields(descriptor);
    if let Some(e) = store().entries.remove(&id) {
        let _ = fs::remove_file(&e.path);
    }
}

/// Lets go of every file `owner` (an engine) took.
pub fn discard_owner(owner: &str) {
    let mut s = store();
    let gone: Vec<String> = s
        .entries
        .iter()
        .filter(|(_, e)| e.owner == owner)
        .map(|(k, _)| k.clone())
        .collect();
    for k in gone {
        if let Some(e) = s.entries.remove(&k) {
            let _ = fs::remove_file(&e.path);
        }
    }
}

/// How many files are kept, for tests.
pub fn kept() -> usize {
    store().entries.len()
}

// --- Taking a request's files ----------------------------------------------

/// A request's form, its files kept: the text fields, and each file's
/// descriptor (a list for `multiple`, null or an empty list for an optional
/// file left out) under its name.
#[derive(Clone, Debug, Default)]
pub struct Upload {
    pub fields: ValueMap,
    pub files: ValueMap,
    /// Every descriptor, in the order the files were kept.
    pub descriptors: Vec<Value>,
}

/// An upload a route can't take, answered before a job starts: `(status,
/// error, detail)`.
pub type Refusal = (u16, &'static str, String);

/// Takes a request's files: checks the body against the route's `files`,
/// keeps each file and returns the form. A refusal keeps nothing.
pub fn take(
    files: &[FileSpec],
    owner: &str,
    content_type: &str,
    body: &[u8],
) -> Result<Upload, Refusal> {
    let ct = content_type.trim().to_ascii_lowercase();
    if !ct.starts_with("multipart/form-data") {
        return Err((
            415,
            "UnsupportedMediaTypeException",
            "This route takes multipart/form-data.".into(),
        ));
    }
    let cap = body_cap(files);
    if body.len() as u64 > cap {
        return Err(too_large_body(cap));
    }
    let malformed = || {
        (
            400,
            "BadRequestException",
            "Malformed multipart/form-data body.".to_string(),
        )
    };
    let b = boundary(content_type).ok_or_else(malformed)?;
    let parts = parse_multipart(body, &b).map_err(|_| malformed())?;

    let mut fields = ValueMap::new();
    let mut by_name: BTreeMap<&str, Vec<&Part>> = BTreeMap::new();
    for part in &parts {
        let spec = files.iter().find(|f| f.name == part.name);
        match (&part.filename, spec) {
            (Some(_), None) => {
                return Err((
                    400,
                    "BadRequestException",
                    format!("This route takes no file named '{}'.", part.name),
                ))
            }
            (Some(_), Some(s)) => by_name.entry(s.name.as_str()).or_default().push(part),
            (None, Some(_)) => {
                return Err((
                    400,
                    "BadRequestException",
                    format!("'{}' must be a file.", part.name),
                ))
            }
            (None, None) => {
                fields.insert(
                    part.name.clone(),
                    Value::from(String::from_utf8_lossy(part.data).into_owned()),
                );
            }
        }
    }

    let mut up = Upload {
        fields,
        ..Default::default()
    };
    let result = (|| {
        for spec in files {
            let got = by_name.get(spec.name.as_str()).cloned().unwrap_or_default();
            if got.is_empty() {
                if spec.required {
                    return Err((
                        400,
                        "MissingFileException",
                        format!("Missing required file '{}'.", spec.name),
                    ));
                }
                up.files.insert(
                    spec.name.clone(),
                    if spec.multiple {
                        Value::Array(Vec::new())
                    } else {
                        Value::Null
                    },
                );
                continue;
            }
            let limit = if spec.multiple { spec.max_count } else { 1 } as usize;
            if got.len() > limit {
                return Err((
                    400,
                    "BadRequestException",
                    format!("Too many files named '{}': at most {}.", spec.name, limit),
                ));
            }
            let mut kept = Vec::new();
            for part in got {
                let part_type = part
                    .content_type
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "application/octet-stream".to_string());
                if !type_allowed(&part_type, &spec.types) {
                    return Err((
                        415,
                        "UnsupportedMediaTypeException",
                        format!(
                            "File '{}' is {}; this route takes {}.",
                            spec.name,
                            part_type,
                            spec.types.join(", ")
                        ),
                    ));
                }
                if part.data.len() as u64 > spec.max_size {
                    return Err((
                        413,
                        "PayloadTooLargeException",
                        format!(
                            "File '{}' is larger than {} bytes.",
                            spec.name, spec.max_size
                        ),
                    ));
                }
                let d = save(
                    owner,
                    part.data,
                    part.filename.as_deref().unwrap_or(""),
                    &part_type,
                    spec.keep_secs,
                )
                .map_err(|e| (500, "InternalServerError", e))?;
                up.descriptors.push(d.clone());
                kept.push(d);
            }
            up.files.insert(
                spec.name.clone(),
                if spec.multiple {
                    Value::Array(kept)
                } else {
                    kept.pop().unwrap_or(Value::Null)
                },
            );
        }
        Ok(())
    })();
    if let Err(refusal) = result {
        for d in &up.descriptors {
            discard_file(d);
        }
        return Err(refusal);
    }
    Ok(up)
}

/// The refusal of a body over [`body_cap`], for a host that checks
/// `Content-Length` before it reads the body.
pub fn too_large_body(cap: u64) -> Refusal {
    (
        413,
        "PayloadTooLargeException",
        format!(
            "The body is larger than this route's files allow ({} bytes).",
            cap
        ),
    )
}

#[cfg(test)]
mod tests;
