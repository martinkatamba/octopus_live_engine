use super::*;
use crate::domain::models::EngineOptions;
use crate::domain::services::RouteRequest;
use crate::vmap;
use crate::Engine;
use std::sync::{Arc, Mutex};

const BOUNDARY: &str = "XyZ123";

/// A form part: `(name, Some((filename, type)), bytes)` for a file,
/// `(name, None, text)` for a field.
type FormPart<'a> = (&'a str, Option<(&'a str, &'a str)>, &'a [u8]);

/// A multipart body.
fn form(parts: &[FormPart]) -> Vec<u8> {
    let mut b = Vec::new();
    for (name, file, data) in parts {
        b.extend_from_slice(format!("--{}\r\n", BOUNDARY).as_bytes());
        match file {
            Some((filename, ct)) => b.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                    name, filename, ct
                )
                .as_bytes(),
            ),
            None => b.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{}\"\r\n\r\n", name).as_bytes(),
            ),
        }
        b.extend_from_slice(data);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(format!("--{}--\r\n", BOUNDARY).as_bytes());
    b
}

fn ct() -> String {
    format!("multipart/form-data; boundary={}", BOUNDARY)
}

fn specs(yaml_files: &str) -> Result<Vec<FileSpec>, String> {
    let v = crate::yaml::parse_yaml(yaml_files).unwrap();
    parse_files(v.get("files"), "route POST /x", "POST")
}

#[test]
fn a_file_is_a_name_or_a_map_with_defaults() {
    let s = specs("files:\n  - avatar\n  - name: extras\n    max_size: 1.5MB\n    types: [image/*]\n    required: false\n    multiple: true\n    max_count: 2\n    keep: 30m\n").unwrap();
    assert_eq!(s[0], FileSpec::named("avatar"));
    assert_eq!(s[0].max_size, 10 * 1024 * 1024);
    assert_eq!(s[1].max_size, 1_572_864);
    assert_eq!(s[1].types, vec!["image/*".to_string()]);
    assert!(!s[1].required && s[1].multiple);
    assert_eq!((s[1].max_count, s[1].keep_secs), (2, 1800.0));
}

#[test]
fn sizes_and_times() {
    let size = |v: Value| parse_size(&v, "at");
    assert_eq!(size(Value::Int(512)), Ok(512));
    assert_eq!(size(Value::from("2KB")), Ok(2048));
    assert_eq!(size(Value::from("1GiB")), Ok(1 << 30));
    assert_eq!(size(Value::from(" 3 mb ")), Ok(3 << 20));
    assert!(size(Value::from("big")).is_err());
    assert!(size(Value::from("0")).is_err());
    assert!(size(Value::Bool(true)).is_err());
    let keep = |v: Value| parse_duration(&v, "at");
    assert_eq!(keep(Value::Int(90)), Ok(90.0));
    assert_eq!(keep(Value::from("2h")), Ok(7200.0));
    assert!(keep(Value::from("2d")).is_err());
}

#[test]
fn a_mistake_in_files_is_refused() {
    for (files, message) in [
        ("files: avatar", "files must be a list"),
        ("files:\n  - {name: a, colour: red}", "unknown key 'colour'"),
        ("files:\n  - {max_size: 1KB}", "each file needs a `name`"),
        ("files:\n  - _secret", "the engine sets that name"),
        ("files:\n  - job_id", "the engine sets that name"),
        ("files:\n  - a\n  - a", "each file name once"),
        (
            "files:\n  - {name: a, types: [png]}",
            "types must be media types",
        ),
        (
            "files:\n  - {name: a, required: maybe}",
            "required must be true or false",
        ),
        (
            "files:\n  - {name: a, max_count: 3}",
            "max_count needs `multiple: true`",
        ),
        (
            "files:\n  - {name: a, multiple: true, max_count: 0}",
            "max_count must be a whole number",
        ),
        (
            "files:\n  - {name: a, max_size: lots}",
            "max_size must be bytes",
        ),
        (
            "files:\n  - {name: a, keep: forever}",
            "keep must be seconds",
        ),
    ] {
        let err = specs(files).unwrap_err();
        assert!(err.contains(message), "{files}: {err}");
    }
    let v = crate::yaml::parse_yaml("files: [a]").unwrap();
    let err = parse_files(v.get("files"), "route GET /x", "GET").unwrap_err();
    assert!(
        err.contains("only a POST, PUT or PATCH route takes files"),
        "{err}"
    );
}

#[test]
fn a_blueprint_with_a_mistake_in_files_fails_to_load() {
    let mut engine = Engine::new("");
    let err = engine
        .register_blueprint_yaml(
            "workflow_name: w\napi:\n  - route: /x\n    method: GET\n    files: [a]\n    steps:\n      - {id: s, activity: A}\n",
        )
        .unwrap_err();
    assert!(
        err.contains("only a POST, PUT or PATCH route takes files"),
        "{err}"
    );
}

#[test]
fn a_body_s_parts() {
    let body = form(&[
        ("note", None, b"hi there"),
        (
            "avatar",
            Some(("cat.png", "image/png")),
            b"\x89PNG\r\n--not-a-boundary",
        ),
        ("empty", Some(("", "text/plain")), b""),
    ]);
    let parts = parse_multipart(&body, BOUNDARY).unwrap();
    assert_eq!(parts.len(), 3);
    assert_eq!(
        (
            parts[0].name.as_str(),
            parts[0].filename.as_deref(),
            parts[0].data
        ),
        ("note", None, &b"hi there"[..])
    );
    assert_eq!(parts[1].filename.as_deref(), Some("cat.png"));
    assert_eq!(parts[1].content_type.as_deref(), Some("image/png"));
    assert_eq!(parts[1].data, b"\x89PNG\r\n--not-a-boundary");
    assert_eq!(
        (parts[2].filename.as_deref(), parts[2].data),
        (Some(""), &b""[..])
    );

    // A preamble, a quoted boundary, an escaped quote and an RFC 5987 name.
    let body = b"preamble\r\n--b\"q\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a\\\"b.txt\"; filename*=UTF-8''caf%C3%A9.txt\r\n\r\nx\r\n--b\"q--".to_vec();
    assert_eq!(
        boundary("multipart/form-data; boundary=\"b\\\"q\""),
        Some("b\"q".into())
    );
    let parts = parse_multipart(&body, "b\"q").unwrap();
    assert_eq!(parts[0].filename.as_deref(), Some("café.txt"));

    for bad in [
        &b"no boundary here"[..],
        b"--XyZ123\r\nno-colon\r\n\r\nx\r\n--XyZ123--",
        b"--XyZ123\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nnever closed",
    ] {
        assert!(parse_multipart(bad, BOUNDARY).is_err());
    }
    assert_eq!(boundary("application/json"), None);
}

#[test]
fn types() {
    let t = |ct: &str, types: &[&str]| {
        type_allowed(ct, &types.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    assert!(t("image/png", &[]));
    assert!(t("IMAGE/PNG; q=1", &["image/png"]));
    assert!(t("image/webp", &["image/*"]));
    assert!(!t("text/plain", &["image/*"]));
    assert!(t("text/plain", &["*/*"]));
}

#[test]
fn a_kept_file_is_read_with_its_id_and_hash_and_goes_when_discarded() {
    let d = save("owner-a", b"hello", "h.txt", "text/plain", 60.0).unwrap();
    assert_eq!(d.get("size").and_then(Value::as_i64), Some(5));
    assert_eq!(file_bytes(&d).unwrap(), b"hello");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(file_path(&d).unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // An id alone, or the wrong hash, reads nothing.
    let id_only = Value::Object(vmap! { "id" => d.get("id").cloned().unwrap() });
    assert!(file_path(&id_only)
        .unwrap_err()
        .starts_with("[UploadGone,LookupError:410]"));
    let mut wrong = d.as_object().unwrap().clone();
    wrong.insert("sha256".into(), Value::from("00"));
    assert!(file_path(&Value::Object(wrong)).is_err());
    let path = file_path(&d).unwrap();
    discard_file(&d);
    assert!(file_path(&d).is_err());
    assert!(!path.exists());
    discard_file(&d); // twice is no error
}

#[test]
fn a_file_goes_when_its_keep_runs_out_or_its_engine_closes() {
    let short = save("owner-b", b"x", "x", "text/plain", 0.05).unwrap();
    let long = save("owner-b", b"y", "y", "text/plain", 60.0).unwrap();
    let other = save("owner-c", b"z", "z", "text/plain", 60.0).unwrap();
    std::thread::sleep(Duration::from_millis(120));
    assert!(file_path(&short).is_err());
    assert!(file_path(&long).is_ok());
    discard_owner("owner-b");
    assert!(file_path(&long).is_err());
    assert!(file_path(&other).is_ok());
    discard_file(&other);
}

#[test]
fn the_body_cap_counts_each_file_at_its_largest() {
    let s = specs("files:\n  - {name: a, max_size: 1KB}\n  - {name: b, max_size: 2KB, multiple: true, max_count: 3}\n").unwrap();
    assert_eq!(body_cap(&s), 1024 + 3 * 2048 + 1024 * 1024);
}

fn refusal(files: &str, content_type: &str, body: &[u8]) -> (u16, &'static str, String) {
    take(&specs(files).unwrap(), "owner-d", content_type, body).unwrap_err()
}

#[test]
fn an_upload_the_route_can_t_take_is_refused_and_keeps_nothing() {
    let route = "files:\n  - {name: avatar, max_size: 10, types: [image/png]}\n  - {name: extras, required: false, multiple: true, max_count: 1}\n";
    let png = Some(("a.png", "image/png"));
    assert_eq!(refusal(route, "application/json", b"{}").0, 415);
    assert_eq!(
        refusal(route, "multipart/form-data", b"x").1,
        "BadRequestException"
    );
    let r = refusal(route, &ct(), &form(&[("note", None, b"x")]));
    assert_eq!(
        (r.0, r.1, r.2.as_str()),
        (
            400,
            "MissingFileException",
            "Missing required file 'avatar'."
        )
    );
    let r = refusal(
        route,
        &ct(),
        &form(&[("avatar", png, b"1"), ("other", png, b"1")]),
    );
    assert_eq!(r.2, "This route takes no file named 'other'.");
    let r = refusal(route, &ct(), &form(&[("avatar", None, b"text")]));
    assert_eq!(r.2, "'avatar' must be a file.");
    let r = refusal(
        route,
        &ct(),
        &form(&[("avatar", Some(("a.gif", "image/gif")), b"1")]),
    );
    assert_eq!(
        (r.0, r.2.as_str()),
        (
            415,
            "File 'avatar' is image/gif; this route takes image/png."
        )
    );
    let r = refusal(route, &ct(), &form(&[("avatar", png, b"12345678901")]));
    assert_eq!(
        (r.0, r.2.as_str()),
        (413, "File 'avatar' is larger than 10 bytes.")
    );
    let r = refusal(
        route,
        &ct(),
        &form(&[
            ("avatar", png, b"1"),
            ("extras", png, b"1"),
            ("extras", png, b"2"),
        ]),
    );
    assert_eq!(r.2, "Too many files named 'extras': at most 1.");
    let big = vec![b'x'; body_cap(&specs(route).unwrap()) as usize + 1];
    let r = refusal(route, &ct(), &big);
    assert_eq!((r.0, r.1), (413, "PayloadTooLargeException"));
}

#[test]
fn the_form_holds_the_text_fields_and_each_file_s_descriptor() {
    let s = specs("files:\n  - avatar\n  - {name: extras, required: false, multiple: true}\n  - {name: cv, required: false}\n").unwrap();
    let up = take(
        &s,
        "owner-e",
        &ct(),
        &form(&[
            ("note", None, b"hi"),
            ("avatar", Some(("a.png", "image/png")), b"AAA"),
        ]),
    )
    .unwrap();
    assert_eq!(up.fields.get("note").and_then(Value::as_str), Some("hi"));
    let avatar = up.files.get("avatar").unwrap();
    assert_eq!(
        avatar.get("filename").and_then(Value::as_str),
        Some("a.png")
    );
    assert_eq!(file_bytes(avatar).unwrap(), b"AAA");
    assert_eq!(up.files.get("extras"), Some(&Value::Array(vec![])));
    assert_eq!(up.files.get("cv"), Some(&Value::Null));
    assert_eq!(up.descriptors.len(), 1);
    discard_owner("owner-e");
}

const PHOTOS: &str = "workflow_name: photos
api:
  - route: /orders/{order_id}/photos
    method: POST
    status_code: 201
    files:
      - {name: photo, max_size: 1KB, types: [image/png]}
      - {name: extras, required: false, multiple: true}
    steps:
      - {id: attach, activity: Attach, is_output: true}
";

fn photos_engine() -> (Engine, Arc<Mutex<Vec<Value>>>) {
    let mut engine = Engine::new("");
    engine.set_options(EngineOptions {
        allow_client_job_ids: true,
        ..Default::default()
    });
    engine.register_blueprint_yaml(PHOTOS).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    engine.register_activity_func(
        "Attach",
        Arc::new(move |input: &ValueMap| {
            let photo = input.get("photo").cloned().unwrap_or(Value::Null);
            let bytes = file_bytes(&photo)?;
            s.lock().unwrap().push(photo.clone());
            Ok(vmap! {
                "order_id" => input.get("order_id").cloned().unwrap_or(Value::Null),
                "note" => input.get("note").cloned().unwrap_or(Value::Null),
                "read" => bytes.len() as i64,
                "extras" => input.get("extras").and_then(Value::as_array).map(|a| a.len() as i64).unwrap_or(-1),
            })
        }),
    );
    (engine, seen)
}

fn attach(
    engine: &Engine,
    job_id: &str,
    photo: &[u8],
    note: &str,
) -> crate::domain::services::RouteAnswer {
    let route = engine.declared_routes().remove(0);
    engine.call_route_upload(
        &route,
        RouteRequest {
            payload: vmap! { "order_id" => "o-1" },
            job_id_candidates: if job_id.is_empty() {
                vec![]
            } else {
                vec![job_id.to_string()]
            },
            ..Default::default()
        },
        &ct(),
        &form(&[
            ("note", None, note.as_bytes()),
            ("photo", Some(("mug.png", "image/png")), photo),
            ("order_id", None, b"from-the-form"),
        ]),
    )
}

#[test]
fn a_route_with_files_runs_its_job_on_the_form() {
    let (engine, seen) = photos_engine();
    let a = attach(&engine, "", b"PNGDATA", "broken");
    assert_eq!(a.status, 201, "{:?}", a.body);
    assert_eq!(a.body.get("read").and_then(Value::as_i64), Some(7));
    assert_eq!(a.body.get("note").and_then(Value::as_str), Some("broken"));
    // The path's value wins over a text field of the same name.
    assert_eq!(a.body.get("order_id").and_then(Value::as_str), Some("o-1"));
    assert_eq!(a.body.get("extras").and_then(Value::as_i64), Some(0));
    // The job's data holds the descriptor, and lists its id under _uploads.
    let job = a.headers.get("X-Job-ID").unwrap();
    let st = engine.get_execution_state(job).unwrap();
    let photo = st.data.get("photo").unwrap();
    assert_eq!(photo.get("sha256"), seen.lock().unwrap()[0].get("sha256"));
    assert_eq!(
        st.data
            .get(crate::domain::services::pipeline_manager::UPLOADS),
        Some(&Value::Array(vec![photo.get("id").cloned().unwrap()]))
    );
}

#[test]
fn a_refused_upload_starts_no_job() {
    let (engine, seen) = photos_engine();
    let a = attach(&engine, "", &[b'x'; 2000], "big");
    assert_eq!(a.status, 413);
    assert!(!a.headers.contains_key("X-Job-ID"));
    assert_eq!(
        a.body.get("error").and_then(Value::as_str),
        Some("PayloadTooLargeException")
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_retried_upload_gets_the_first_answer_and_lets_go_of_its_copy() {
    let (engine, seen) = photos_engine();
    let first = attach(&engine, "photo-1", b"PNG", "broken");
    assert_eq!(first.status, 201);
    let retry = attach(&engine, "photo-1", b"PNG", "broken");
    assert_eq!((retry.status, &retry.body), (201, &first.body));
    assert_eq!(seen.lock().unwrap().len(), 1);
    // Other bytes under the same ID are another request.
    let other = attach(&engine, "photo-1", b"GIF", "broken");
    assert_eq!(other.status, 422);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_form_s_job_id_names_the_job_after_the_header() {
    let (engine, _) = photos_engine();
    let route = engine.declared_routes().remove(0);
    let a = engine.call_route_upload(
        &route,
        RouteRequest::default(),
        &ct(),
        &form(&[
            ("job_id", None, b"from-form"),
            ("photo", Some(("a.png", "image/png")), b"P"),
        ]),
    );
    assert_eq!(
        a.headers.get("X-Job-ID").map(String::as_str),
        Some("from-form")
    );
}

#[test]
fn an_activity_reading_a_gone_file_fails_with_410() {
    let (engine, _) = photos_engine();
    let route = engine.declared_routes().remove(0);
    // Not through the form: a descriptor the store doesn't have.
    let fake =
        Value::Object(vmap! { "id" => "0".repeat(32), "sha256" => "ab", "filename" => "x.png" });
    let a = engine.call_route(
        &route,
        RouteRequest {
            payload: vmap! { "photo" => fake },
            ..Default::default()
        },
    );
    assert_eq!(a.status, 410, "{:?}", a.body);
}

#[test]
fn closing_the_engine_lets_go_of_its_files() {
    let (engine, seen) = photos_engine();
    assert_eq!(attach(&engine, "", b"PNG", "n").status, 201);
    let photo = seen.lock().unwrap()[0].clone();
    assert!(file_path(&photo).is_ok());
    assert!(engine.close_state_store_within(Duration::from_secs(5)));
    assert!(file_path(&photo).is_err());
}

#[test]
fn the_api_docs_show_a_form_with_a_file_picker_for_each_file() {
    let s = specs("files:\n  - {name: photo, max_size: 2MB, types: [image/png, image/jpeg]}\n  - {name: extras, required: false, multiple: true, max_count: 3}\n").unwrap();
    let model = crate::json::parse(
        r#"{"type": "object", "properties": {"note": {"type": "string"}}, "required": ["note"]}"#,
    )
    .unwrap();
    let body = openapi_request_body(&s, Some(&model));
    let media = body
        .get("content")
        .and_then(|c| c.get("multipart/form-data"))
        .unwrap();
    let schema = media.get("schema").unwrap();
    let props = schema.get("properties").unwrap();
    assert_eq!(
        props
            .get("note")
            .and_then(|n| n.get("type"))
            .and_then(Value::as_str),
        Some("string")
    );
    let photo = props.get("photo").unwrap();
    assert_eq!(photo.get("format").and_then(Value::as_str), Some("binary"));
    assert_eq!(
        photo.get("description").and_then(Value::as_str),
        Some("Takes image/png or image/jpeg, up to 2 MB.")
    );
    let extras = props.get("extras").unwrap();
    assert_eq!(extras.get("maxItems").and_then(Value::as_i64), Some(3));
    assert_eq!(
        extras.get("description").and_then(Value::as_str),
        Some("Takes up to 3 files: any type, up to 10 MB each.")
    );
    assert_eq!(
        schema.get("required"),
        Some(&Value::Array(vec![
            Value::from("note"),
            Value::from("photo")
        ]))
    );
    assert_eq!(
        media
            .get("encoding")
            .and_then(|e| e.get("photo"))
            .and_then(|p| p.get("contentType"))
            .and_then(Value::as_str),
        Some("image/png, image/jpeg")
    );
}
