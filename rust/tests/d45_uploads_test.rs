//! D45: a route with `files:` takes multipart/form-data, as in Python (D43).
//! The activity gets each file's descriptor, never its bytes, and reads the
//! bytes with `file_bytes`; an upload the route can't take is refused before
//! a job starts; a retry under the same job ID gets the first answer (D44);
//! the API docs show the form; and the server reads a body as large as the
//! route's files allow.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use octopus_live_engine::{
    discard_file, file_bytes, HttpRequest, HttpResponse, OctopusLiveEngine, Router, Value, ValueMap,
};

const PHOTOS: &str = r#"
workflow_name: photos
version: "1.0.0"
api:
  - route: /api/v1/orders/{order_id}/photos
    method: POST
    status_code: 201
    input_model: PhotoForm
    files:
      - {name: photo, max_size: 1KB, types: [image/png, image/jpeg]}
      - {name: extras, required: false, multiple: true, max_count: 2}
    steps:
      - {id: attach, activity: Attach, is_output: true}
  - route: /api/v1/big
    method: POST
    files:
      - {name: video, max_size: 40MB}
    steps:
      - {id: size, activity: Size, is_output: true}
"#;

fn router(calls: Arc<Mutex<usize>>) -> Router {
    let mut engine = OctopusLiveEngine::new("");
    engine.set_options(octopus_live_engine::domain::models::EngineOptions {
        allow_client_job_ids: true,
        ..Default::default()
    });
    engine.register_blueprint_yaml(PHOTOS).unwrap();
    engine.register_model(
        "PhotoForm",
        octopus_live_engine::json::parse(
            r#"{"type": "object", "properties": {"note": {"type": "string"}}}"#,
        )
        .unwrap(),
    );
    engine.register_activity(
        "Attach",
        move |input: &ValueMap| -> Result<ValueMap, String> {
            *calls.lock().unwrap() += 1;
            let photo = input.get("photo").cloned().unwrap_or(Value::Null);
            let bytes = file_bytes(&photo)?;
            let extras = input
                .get("extras")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(99);
            let mut out = ValueMap::new();
            out.insert(
                "order_id".into(),
                input.get("order_id").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                "note".into(),
                input.get("note").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                "filename".into(),
                photo.get("filename").cloned().unwrap_or(Value::Null),
            );
            out.insert("read".into(), Value::Int(bytes.len() as i64));
            out.insert("extras".into(), Value::Int(extras as i64));
            Ok(out)
        },
    );
    engine.register_activity("Size", |input: &ValueMap| -> Result<ValueMap, String> {
        let video = input.get("video").cloned().unwrap_or(Value::Null);
        let n = file_bytes(&video)?.len();
        discard_file(&video);
        let mut out = ValueMap::new();
        out.insert("read".into(), Value::Int(n as i64));
        Ok(out)
    });
    let mut router = Router::new();
    engine.mount_routes(&mut router);
    router
}

type Part<'a> = (&'a str, Option<(&'a str, &'a str)>, &'a [u8]);

fn form(parts: &[Part]) -> Vec<u8> {
    let mut b = Vec::new();
    for (name, file, data) in parts {
        b.extend_from_slice(b"--BOUNDARY\r\n");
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
    b.extend_from_slice(b"--BOUNDARY--\r\n");
    b
}

fn upload(router: &Router, job_id: &str, parts: &[Part]) -> HttpResponse {
    let mut req = HttpRequest::new("POST", "/api/v1/orders/o-1/photos")
        .with_header("Content-Type", "multipart/form-data; boundary=BOUNDARY")
        .with_body(form(parts));
    if !job_id.is_empty() {
        req = req.with_header("X-Job-ID", job_id);
    }
    router.serve_http(req)
}

// The bytes end in a marker no job ID, hash or timestamp can hold.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nmug-pixels";

#[test]
fn a_route_with_files_takes_the_form_and_its_activity_reads_the_file() {
    let r = router(Arc::default());
    let w = upload(
        &r,
        "",
        &[
            ("note", None, b"broken"),
            ("photo", Some(("mug.png", "image/png")), PNG),
            ("extras", Some(("a.png", "image/png")), PNG),
        ],
    );
    assert_eq!(w.code, 201, "{}", w.body_string());
    let body = w.json().unwrap();
    assert_eq!(body.get("read"), Some(&Value::Int(PNG.len() as i64)));
    assert_eq!(
        body.get("filename").and_then(Value::as_str),
        Some("mug.png")
    );
    assert_eq!(body.get("note").and_then(Value::as_str), Some("broken"));
    assert_eq!(body.get("order_id").and_then(Value::as_str), Some("o-1"));
    assert_eq!(body.get("extras"), Some(&Value::Int(1)));

    // The job's data holds the descriptor, never the bytes.
    let raw = r.serve_http(
        HttpRequest::new("POST", "/api/v1/orders/o-1/photos?raw=1")
            .with_header("Content-Type", "multipart/form-data; boundary=BOUNDARY")
            .with_body(form(&[("photo", Some(("mug.png", "image/png")), PNG)])),
    );
    assert_eq!(raw.code, 201, "{}", raw.body_string());
    let data = raw.json().unwrap().get("data").cloned().unwrap();
    let photo = data.get("photo").unwrap();
    assert_eq!(photo.get("size"), Some(&Value::Int(PNG.len() as i64)));
    assert!(photo.get("sha256").and_then(Value::as_str).is_some());
    assert!(!raw.body_string().contains("mug-pixels"));
}

#[test]
fn an_upload_the_route_can_t_take_is_refused_before_a_job() {
    let calls = Arc::new(Mutex::new(0));
    let r = router(calls.clone());
    let cases: Vec<(Vec<Part>, u16, &str)> = vec![
        (vec![("note", None, b"x")], 400, "MissingFileException"),
        (
            vec![("photo", Some(("a.gif", "image/gif")), b"GIF8")],
            415,
            "UnsupportedMediaTypeException",
        ),
        (
            vec![("photo", Some(("a.png", "image/png")), &[0u8; 1025])],
            413,
            "PayloadTooLargeException",
        ),
        (
            vec![
                ("photo", Some(("a.png", "image/png")), PNG),
                ("cv", Some(("c.pdf", "application/pdf")), b"%PDF"),
            ],
            400,
            "BadRequestException",
        ),
    ];
    for (parts, code, error) in cases {
        let w = upload(&r, "", &parts);
        assert_eq!(w.code, code, "{}", w.body_string());
        assert_eq!(
            w.json().unwrap().get("error").and_then(Value::as_str),
            Some(error)
        );
        assert_eq!(w.header("X-Job-ID"), "");
    }
    // JSON isn't a form.
    let w = r.serve_http(
        HttpRequest::new("POST", "/api/v1/orders/o-1/photos")
            .with_header("Content-Type", "application/json")
            .with_body(b"{}".to_vec()),
    );
    assert_eq!(w.code, 415);
    assert_eq!(*calls.lock().unwrap(), 0);
}

#[test]
fn a_retried_upload_gets_the_first_answer() {
    let calls = Arc::new(Mutex::new(0));
    let r = router(calls.clone());
    let parts: Vec<Part> = vec![
        ("note", None, b"n"),
        ("photo", Some(("m.png", "image/png")), PNG),
    ];
    let first = upload(&r, "photo-1", &parts);
    assert_eq!(first.code, 201, "{}", first.body_string());
    let retry = upload(&r, "photo-1", &parts);
    assert_eq!(
        (retry.code, retry.body_string()),
        (201, first.body_string())
    );
    assert_eq!(*calls.lock().unwrap(), 1);
    let other = upload(
        &r,
        "photo-1",
        &[
            ("note", None, b"other"),
            ("photo", Some(("m.png", "image/png")), PNG),
        ],
    );
    assert_eq!(other.code, 422);
}

#[test]
fn the_api_docs_show_the_form() {
    let r = router(Arc::default());
    let w = r.serve_http(HttpRequest::new("GET", "/openapi.json"));
    assert_eq!(w.code, 200);
    let doc = w.json().unwrap();
    let op = doc
        .get("paths")
        .and_then(|p| p.get("/api/v1/orders/{order_id}/photos"))
        .and_then(|p| p.get("post"))
        .unwrap();
    let schema = op
        .get("requestBody")
        .and_then(|b| b.get("content"))
        .and_then(|c| c.get("multipart/form-data"))
        .and_then(|m| m.get("schema"))
        .unwrap();
    let props = schema.get("properties").unwrap();
    assert_eq!(
        props
            .get("photo")
            .and_then(|p| p.get("description"))
            .and_then(Value::as_str),
        Some("Takes image/png or image/jpeg, up to 1 KB.")
    );
    assert!(props.get("note").is_some());
}

#[test]
fn the_server_reads_a_body_as_large_as_the_route_s_files_allow() {
    let r = router(Arc::default());
    assert!(r.max_body_bytes() >= 40 * 1024 * 1024);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let _ = r.serve(listener);
    });
    let video = vec![b'v'; 33 * 1024 * 1024]; // over the old 32 MB ceiling
    let body = form(&[("video", Some(("v.mp4", "video/mp4")), &video)]);
    let mut s = TcpStream::connect(addr).unwrap();
    write!(
        s,
        "POST /api/v1/big HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=BOUNDARY\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .unwrap();
    s.write_all(&body).unwrap();
    let mut answer = String::new();
    s.read_to_string(&mut answer).unwrap();
    assert!(
        answer.starts_with("HTTP/1.1 200"),
        "{}",
        &answer[..answer.len().min(300)]
    );
    assert!(
        answer.contains(&format!("\"read\":{}", video.len())),
        "{}",
        answer
    );
}
