//! `/stream/<job_id>` over a real socket: events reach the client, and a
//! client that goes away ends its subscription even when no more events come.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use octopus_live_engine::domain::models::{LiveEvent, WorkflowBlueprint, WorkflowStep};
use octopus_live_engine::domain::ports::IStateStore;
use octopus_live_engine::{vmap, OctopusLiveEngine, Value, ValueMap};

fn serve(engine: &mut OctopusLiveEngine) -> SocketAddr {
    let router = engine.get_router();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || router.serve(listener));
    addr
}

fn engine() -> OctopusLiveEngine {
    let mut e = OctopusLiveEngine::new("");
    e.register_activity("Noop", |_: &ValueMap| -> Result<ValueMap, String> {
        Ok(ValueMap::new())
    });
    e.register_blueprint(WorkflowBlueprint {
        workflow_name: "streamed".to_string(),
        version: "1.0.0".to_string(),
        steps: vec![WorkflowStep {
            id: "noop".to_string(),
            activity: "Noop".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    e
}

/// Opens the stream and reads up to the end of the response head.
fn open_stream(addr: SocketAddr, job_id: &str) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET /api/v1.0.0/streamed/stream/{job_id} HTTP/1.1\r\nHost: x\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    reader
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_published_event_reaches_the_client() {
    let mut e = engine();
    let addr = serve(&mut e);
    let store: Arc<dyn IStateStore> = e.state_store.clone();

    let mut reader = open_stream(addr, "job-1");
    wait_until("the stream subscribes", || store.has_listeners("job-1"));
    store
        .publish_event(
            "job-1",
            LiveEvent {
                event: "step_completed".to_string(),
                data: Value::Object(vmap! { "step_id" => "noop" }),
            },
        )
        .unwrap();

    let mut event = String::new();
    reader.read_line(&mut event).unwrap();
    assert_eq!(event, "event: step_completed\n");
    let mut data = String::new();
    reader.read_line(&mut data).unwrap();
    assert!(data.contains("\"step_id\":\"noop\""), "{data}");
}

#[test]
fn a_client_that_leaves_ends_its_subscription() {
    let mut e = engine();
    let addr = serve(&mut e);
    let store: Arc<dyn IStateStore> = e.state_store.clone();
    let job = e.execute_sync("streamed", ValueMap::new()).unwrap();

    // The job has finished: no event will ever come for it.
    let reader = open_stream(addr, &job.job_id);
    wait_until("the stream subscribes", || store.has_listeners(&job.job_id));
    drop(reader);

    wait_until("the subscription ends", || {
        !store.has_listeners(&job.job_id)
    });
}
