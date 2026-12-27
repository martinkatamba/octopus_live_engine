//! D45: a route that takes files, through the C ABI as a host calls it.

use std::ffi::{c_void, CString};

use super::*;
use octopus_core::json::{parse, Value};

const PHOTOS: &str = r#"
workflow_name: photos
api:
  - route: /api/orders/{order_id}/photos
    method: POST
    status_code: 201
    files:
      - {name: photo, max_size: 1KB, types: [image/png]}
    steps:
      - {id: attach, activity: Attach, is_output: true}
"#;

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn take_json(buf: OctopusBuf) -> Value {
    let text = unsafe { String::from_utf8_lossy(std::slice::from_raw_parts(buf.ptr, buf.len)) }
        .into_owned();
    unsafe { octopus_buf_free(buf) };
    parse(&text).unwrap()
}

fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.get(key).unwrap_or(&Value::Null)
}

/// Reads the photo through `octopus_upload_path`, as a host's activity
/// would, and answers its size and the descriptor.
unsafe extern "C" fn attach(
    _user_data: *mut c_void,
    input: *const u8,
    input_len: usize,
    out: *mut OctopusOut,
) -> i32 {
    let input =
        parse(std::str::from_utf8(std::slice::from_raw_parts(input, input_len)).unwrap()).unwrap();
    let photo = field(&input, "photo").clone();
    let mut path = OctopusBuf::from_vec(Vec::new());
    let status = octopus_upload_path(c(&photo.to_json_string()).as_ptr(), &mut path);
    let text = if status == OCTOPUS_OK {
        let path = take_json(path);
        let bytes = std::fs::read(path.as_str().unwrap()).unwrap();
        format!(
            r#"{{"read": {}, "photo": {}, "note": {}}}"#,
            bytes.len(),
            photo.to_json_string(),
            field(&input, "note").to_json_string()
        )
    } else {
        field(&take_json(octopus_last_error()), "message")
            .as_str()
            .unwrap()
            .to_string()
    };
    octopus_out_write(out, text.as_ptr(), text.len());
    if status == OCTOPUS_OK {
        OCTOPUS_OK
    } else {
        1
    }
}

fn form(photo: &[u8], photo_type: &str) -> Vec<u8> {
    let mut b = b"--B\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nbroken\r\n".to_vec();
    b.extend_from_slice(
        format!(
            "--B\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"mug.png\"\r\nContent-Type: {}\r\n\r\n",
            photo_type
        )
        .as_bytes(),
    );
    b.extend_from_slice(photo);
    b.extend_from_slice(b"\r\n--B--\r\n");
    b
}

unsafe fn call(engine: *mut OctopusEngine, body: &[u8]) -> Value {
    let mut out = OctopusBuf::from_vec(Vec::new());
    let status = octopus_call_route_upload(
        engine,
        c("POST").as_ptr(),
        c("/api/orders/{order_id}/photos").as_ptr(),
        c(r#"{"payload": {"order_id": "o-1"}}"#).as_ptr(),
        c("multipart/form-data; boundary=B").as_ptr(),
        body.as_ptr(),
        body.len(),
        &mut out,
    );
    assert_eq!(status, OCTOPUS_OK, "{:?}", take_json(octopus_last_error()));
    take_json(out)
}

#[test]
fn a_route_with_files_takes_the_body_and_its_activity_reads_the_file() {
    unsafe {
        let engine = octopus_engine_new(std::ptr::null());
        assert_eq!(
            octopus_register_blueprint(engine, c(PHOTOS).as_ptr()),
            OCTOPUS_OK
        );
        assert_eq!(
            octopus_register_activity(
                engine,
                c("Attach").as_ptr(),
                Some(attach),
                std::ptr::null_mut()
            ),
            OCTOPUS_OK
        );

        // The route says what it takes, for the host's limit and API docs.
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(octopus_declared_routes(engine, &mut out), OCTOPUS_OK);
        let routes = take_json(out);
        let route = &routes.as_array().unwrap()[0];
        assert_eq!(field(route, "body_cap"), &Value::Int(1024 + 1024 * 1024));
        assert!(field(field(route, "request_body"), "content")
            .get("multipart/form-data")
            .is_some());
        let file = &field(route, "files").as_array().unwrap()[0];
        assert_eq!(field(file, "name").as_str(), Some("photo"));
        assert_eq!(
            field(file, "description").as_str(),
            Some("Takes image/png, up to 1 KB.")
        );

        let answer = call(engine, &form(b"PNGDATA", "image/png"));
        assert_eq!(field(&answer, "status"), &Value::Int(201));
        let body = field(&answer, "body");
        assert_eq!(field(body, "read"), &Value::Int(7));
        assert_eq!(field(body, "note").as_str(), Some("broken"));

        // Discarded, the file is gone: its path is refused as UploadGone.
        let photo = field(body, "photo").to_json_string();
        assert_eq!(octopus_upload_discard(c(&photo).as_ptr()), OCTOPUS_OK);
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_upload_path(c(&photo).as_ptr(), &mut out),
            OCTOPUS_ERR_NOT_FOUND
        );
        let err = take_json(octopus_last_error());
        assert_eq!(field(&err, "type").as_str(), Some("UploadGone"));

        // Another type is refused before a job starts.
        let refused = call(engine, &form(b"GIF", "image/gif"));
        assert_eq!(field(&refused, "status"), &Value::Int(415));
        assert_eq!(field(field(&refused, "headers"), "X-Job-ID"), &Value::Null);

        octopus_engine_free(engine);
    }
}

#[test]
fn a_body_over_the_cap_is_answered_without_reading_it() {
    unsafe {
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(octopus_upload_too_large(2048, &mut out), OCTOPUS_OK);
        let answer = take_json(out);
        assert_eq!(field(&answer, "status"), &Value::Int(413));
        assert_eq!(
            field(field(&answer, "body"), "detail").as_str(),
            Some("The body is larger than this route's files allow (2048 bytes).")
        );
    }
}

#[test]
fn a_host_that_runs_the_route_itself_takes_the_files_from_the_core() {
    unsafe {
        let engine = octopus_engine_new(std::ptr::null());
        // A route without /api: the engine mounts it under the prefix, and
        // the host may name it either way.
        let bp = "workflow_name: snaps\napi:\n  - route: /snaps\n    method: POST\n    files: [snap]\n    steps:\n      - {id: s, activity: S}\n  - route: /plain\n    method: POST\n    steps:\n      - {id: s, activity: S}\n";
        assert_eq!(
            octopus_register_blueprint(engine, c(bp).as_ptr()),
            OCTOPUS_OK
        );
        for route in ["/snaps", "/api/v1.0.0/snaps/snaps"] {
            let mut out = OctopusBuf::from_vec(Vec::new());
            assert_eq!(
                octopus_route_files(
                    engine,
                    c("snaps").as_ptr(),
                    c("post").as_ptr(),
                    c(route).as_ptr(),
                    &mut out
                ),
                OCTOPUS_OK
            );
            let files = take_json(out);
            assert_eq!(field(&files, "body_cap"), &Value::Int(11 * 1024 * 1024));
        }
        let mut out = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_route_files(
                engine,
                c("snaps").as_ptr(),
                c("POST").as_ptr(),
                c("/plain").as_ptr(),
                &mut out
            ),
            OCTOPUS_OK
        );
        assert_eq!(take_json(out), Value::Null);

        let body = b"--B\r\nContent-Disposition: form-data; name=\"snap\"; filename=\"s.jpg\"\r\nContent-Type: image/jpeg\r\n\r\nJPG\r\n--B--\r\n";
        let take = |ct: &str| {
            let mut out = OctopusBuf::from_vec(Vec::new());
            assert_eq!(
                octopus_upload_take(
                    engine,
                    c("snaps").as_ptr(),
                    c("POST").as_ptr(),
                    c("/snaps").as_ptr(),
                    c(ct).as_ptr(),
                    body.as_ptr(),
                    body.len(),
                    &mut out,
                ),
                OCTOPUS_OK
            );
            take_json(out)
        };
        let taken = take("multipart/form-data; boundary=B");
        let form = field(&taken, "form");
        let snap = field(field(form, "files"), "snap").clone();
        assert_eq!(field(&snap, "size"), &Value::Int(3));
        assert_eq!(field(form, "descriptors").as_array().map(Vec::len), Some(1));
        let mut path = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_upload_path(c(&snap.to_json_string()).as_ptr(), &mut path),
            OCTOPUS_OK
        );
        assert_eq!(
            std::fs::read(take_json(path).as_str().unwrap()).unwrap(),
            b"JPG"
        );

        let refused = take("application/json");
        assert_eq!(
            field(field(&refused, "refused"), "status"),
            &Value::Int(415)
        );

        // Freeing the engine lets go of its files.
        octopus_engine_free(engine);
        let mut path = OctopusBuf::from_vec(Vec::new());
        assert_eq!(
            octopus_upload_path(c(&snap.to_json_string()).as_ptr(), &mut path),
            OCTOPUS_ERR_NOT_FOUND
        );
    }
}
