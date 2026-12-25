pub mod async_dispatcher;
pub mod callable_executor;
pub mod db_tls;
#[cfg(feature = "duckdb")]
pub mod duckdb_store;
pub mod in_memory_store;
pub mod redis_kv;
pub mod redis_store;
pub mod relational_store;
pub mod sql_backend;
pub mod store_factory;
#[cfg(feature = "temporal")]
pub mod temporal_dispatcher;
pub mod yaml_repository;

pub use async_dispatcher::*;
pub use callable_executor::*;
pub use in_memory_store::*;
pub use redis_store::*;
pub use relational_store::*;
pub use store_factory::*;
#[cfg(feature = "temporal")]
pub use temporal_dispatcher::TemporalAsyncActivityDispatcher;
pub use yaml_repository::*;

/// A kept wait (D38) is listed, replaced by a second save, taken once
/// however many threads take it at once, and gone after.
#[cfg(test)]
pub(crate) fn check_wait_store(ws: std::sync::Arc<dyn crate::domain::ports::IWaitStore>) {
    ws.save_wait("job_a", "refunds", r#"{"v":1}"#).unwrap();
    ws.save_wait("job_a", "refunds", r#"{"v":2}"#).unwrap();
    assert_eq!(ws.list_waits().unwrap(), vec![r#"{"v":2}"#.to_string()]);
    let takers: Vec<_> = (0..8)
        .map(|_| {
            let ws = std::sync::Arc::clone(&ws);
            std::thread::spawn(move || matches!(ws.take_wait("job_a"), Ok(Some(_))))
        })
        .collect();
    let taken = takers
        .into_iter()
        .map(|t| t.join().unwrap())
        .filter(|got| *got)
        .count();
    assert_eq!(taken, 1);
    assert_eq!(ws.take_wait("job_a").unwrap(), None);
    assert!(ws.list_waits().unwrap().is_empty());
}
