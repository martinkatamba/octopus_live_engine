//! What a background (`async: true`) step gets: only its `input` fields
//! (plus `job_id`), else all the data except masked fields; a masked field
//! deeper in the data is masked (D25).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use octopus_live_engine::{vmap, OctopusLiveEngine, Value, ValueMap};

const BLUEPRINT: &str = r#"
workflow_name: async_payload
version: "1.0.0"
masking:
  fields: [password]
  mask_value: "[hidden]"
steps:
  - id: step_all
    activity: CaptureAll
    async: true
  - id: step_input
    activity: CaptureInput
    async: true
    input: [name, profile]
"#;

#[test]
fn test_background_steps_never_get_masked_fields() {
    let seen: Arc<Mutex<Vec<(String, ValueMap)>>> = Arc::new(Mutex::new(Vec::new()));
    let mut engine = OctopusLiveEngine::new("");
    for name in ["CaptureAll", "CaptureInput"] {
        let seen = Arc::clone(&seen);
        engine.register_activity(name, move |input: &ValueMap| -> Result<ValueMap, String> {
            seen.lock().unwrap().push((name.to_string(), input.clone()));
            Ok(ValueMap::new())
        });
    }
    let dir = std::env::temp_dir().join(format!("async_payload_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("async_payload.yaml");
    std::fs::write(&path, BLUEPRINT).unwrap();
    engine.load_blueprint_file(path.to_str().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    let profile = vmap! { "password" => "s3cret", "city" => "Kampala" };
    let input = vmap! {
        "job_id" => "job_async_payload",
        "name" => "Ada",
        "password" => "pw1",
        "_injected_password" => "pw2",
        "profile" => Value::Object(profile.clone()),
    };
    engine.execute_sync("async_payload", input).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    while seen.lock().unwrap().len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let seen = seen.lock().unwrap();
    let get = |name: &str| {
        seen.iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| p.clone())
            .unwrap()
    };

    // Without input: no masked field, at the top or deeper.
    let all = get("CaptureAll");
    assert_eq!(all.get("name").and_then(|v| v.as_str()), Some("Ada"));
    assert!(!all.contains_key("password"));
    assert!(!all.contains_key("_injected_password"));
    let Some(Value::Object(p)) = all.get("profile") else {
        panic!("profile: {:?}", all)
    };
    assert_eq!(p.get("password").and_then(|v| v.as_str()), Some("[hidden]"));
    assert_eq!(p.get("city").and_then(|v| v.as_str()), Some("Kampala"));

    // With input: those fields as they are (listing them is the opt-in).
    let with_input = get("CaptureInput");
    let mut keys: Vec<&String> = with_input.keys().collect();
    keys.sort();
    assert_eq!(keys, ["job_id", "name", "profile"]);
    assert_eq!(with_input.get("profile"), Some(&Value::Object(profile)));
}
