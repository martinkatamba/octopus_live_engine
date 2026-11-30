//! Hello world for the OCTOPUS Live Engine.
//!
//!   cargo run
//!
//! Then call it, and open the visualizer:
//!
//!   curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada"}'
//!   open http://localhost:8001/visualizer?domain=hello_world

use octopus_live_engine::{new_live_engine, vmap, ValueMap};

/// "ada lovelace" -> "Ada Lovelace".
fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f
                    .to_uppercase()
                    .chain(c.flat_map(char::to_lowercase))
                    .collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn text(input: &ValueMap, key: &str) -> String {
    input
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn main() {
    let mut engine = new_live_engine("");

    // Activities are plain functions: a map in, a map out. The blueprint
    // (hello_world.yaml) names them and decides the order they run in. What
    // each returns is merged into the job's data, so later steps see it.

    engine.register_activity(
        "CheckName",
        |input: &ValueMap| -> Result<ValueMap, String> {
            let name = text(input, "name");
            if name.trim().is_empty() {
                return Err("name is required".to_string());
            }
            Ok(vmap! { "name" => title_case(&name) })
        },
    );

    engine.register_activity("Greeting", |input: &ValueMap| -> Result<ValueMap, String> {
        Ok(vmap! { "greeting" => format!("Hello, {}!", text(input, "name")) })
    });

    engine.register_activity(
        "VipGreeting",
        |input: &ValueMap| -> Result<ValueMap, String> {
            let greeting = format!(
                "Welcome back, {}! Your usual table is ready.",
                text(input, "name")
            );
            Ok(vmap! { "greeting" => greeting })
        },
    );

    engine.register_activity("Reply", |input: &ValueMap| -> Result<ValueMap, String> {
        Ok(vmap! { "message" => text(input, "greeting") })
    });

    let blueprint = concat!(env!("CARGO_MANIFEST_DIR"), "/hello_world.yaml");
    engine
        .load_blueprint_file(blueprint)
        .expect("hello_world.yaml");

    // Your declared routes, plus the visualizer and job history.
    let port = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8001);
    println!(
        "Listening on http://localhost:{port}; the visualizer is at /visualizer?domain=hello_world"
    );
    engine.start_server(port).expect("server");
}
