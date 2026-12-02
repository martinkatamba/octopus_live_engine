use octopus_live_engine::domain::ports::IVisualizerCompiler;
use octopus_live_engine::{new_live_engine, Value};

/// The `type` of every node in a diagram.
fn node_types(diag: &octopus_live_engine::ValueMap) -> Vec<String> {
    let nodes = match diag.get("nodes") {
        Some(Value::Array(arr)) => arr,
        _ => panic!("Expected nodes array in diagram"),
    };
    nodes
        .iter()
        .filter_map(|node| match node {
            Value::Object(n) => match n.get("data") {
                Some(Value::Object(data)) => data
                    .get("type")
                    .and_then(|v: &Value| v.as_str())
                    .map(str::to_string),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn test_visualizer_diagram_compilation_all_nodes() {
    let mut engine = new_live_engine("");
    engine
        .load_blueprint_file("enterprise_settlement_workflow.yaml")
        .expect("Failed to load blueprint");

    // With no route named, the diagram shows the first declared route,
    // /api/v1/settlement/process: the loop, branch, async and activity steps.
    let process = engine
        .visualizer_service
        .compile_x6_diagram("enterprise_settlement_gateway", None, None, None)
        .expect("Failed to compile X6 diagram");
    let types = node_types(&process);
    for expected in ["loop", "branch", "async", "activity"] {
        assert!(
            types.iter().any(|t| t == expected),
            "Expected {expected} node in the default diagram, got {types:?}"
        );
    }

    // The signal step is in the two-phase settlement route.
    let hold = engine
        .visualizer_service
        .compile_x6_diagram(
            "enterprise_settlement_gateway",
            None,
            Some("/api/v1/settlement/authorize_and_hold"),
            Some("POST"),
        )
        .expect("Failed to compile X6 diagram");
    let types = node_types(&hold);
    assert!(
        types.iter().any(|t| t == "signal"),
        "Expected signal node in the authorize_and_hold diagram, got {types:?}"
    );
}
