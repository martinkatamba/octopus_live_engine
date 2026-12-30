use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::adapters::outbound::in_memory_store::InMemoryStateStore;
use crate::adapters::outbound::sql_backend::{SqlBackend, SqlRow, SqlStatement, SqlValue};
use crate::domain::models::{ExecutionState, ExecutionStatus, LiveEvent, StepExecutionTrace};
use crate::domain::ports::{IStateStore, IWaitStore};
use crate::json::{self, Value, ValueMap};

/// Columns of `execution_states`, in the order every dialect selects them.
const STATE_COLUMNS: &str = "job_id, workflow_name, status, route, method, \
     current_step_id, current_index, total_steps, \
     data, output_data, error, started_at, finished_at, \
     client_host, duration_ms, error_code, error_type, status_code, error_headers";

/// Columns of `step_traces` read back for a job (prefixed by job_id in bulk reads).
const TRACE_COLUMNS: &str = "step_id, activity_name, status, input_payload, \
     output_payload, error_message, started_at, finished_at, duration_ms";

/// Columns added after the first schema, as `(table, column, kind)`. A
/// database created before them gets them when a store opens it, so its
/// saves don't fail (and jobs don't stay in memory only).
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("execution_states", "client_host", "text"),
    ("execution_states", "duration_ms", "real"),
    ("execution_states", "error_code", "int"),
    ("execution_states", "error_type", "text"),
    ("execution_states", "status_code", "int"),
    ("execution_states", "error_headers", "long_text"),
    ("step_traces", "duration_ms", "real"),
];

/// The table layout matches the Go engine, so both can share one database.
pub trait SqlDialect: Send + Sync {
    fn name(&self) -> &str;
    fn placeholder(&self, index: usize) -> String;
    fn ddl_execution_states(&self) -> &str;
    fn ddl_step_traces(&self) -> &str;
    fn upsert_execution_state_sql(&self) -> &str;
    fn insert_step_trace_sql(&self) -> &str;
    fn select_state_sql(&self) -> &str;
    fn select_traces_sql(&self) -> &str;
    fn list_states_sql(&self, has_workflow: bool) -> &str;
    fn delete_traces_sql(&self) -> &str;
    /// Row-limit clause appended after ORDER BY, with the limit bound at `index`.
    /// SQL types for the columns added after the first schema, by kind:
    /// `text`, `long_text` (a JSON value of any size), `real` or `int`.
    fn column_type(&self, kind: &str) -> &str;
    /// The table paused jobs' waits are kept in (D38): `taken` holds the
    /// token of the engine that claimed a wait, so only one resumes it.
    fn ddl_waits(&self) -> String {
        "CREATE TABLE IF NOT EXISTS octopus_waits (
            job_id VARCHAR(255) PRIMARY KEY,
            workflow_name VARCHAR(255) NOT NULL,
            body TEXT NOT NULL,
            taken VARCHAR(64)
        )"
        .to_string()
    }

    /// Adds a column to an existing table.
    fn add_column_sql(&self, table: &str, column: &str, ty: &str) -> String {
        format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, ty)
    }

    fn limit_clause(&self, index: usize) -> String {
        format!("LIMIT {}", self.placeholder(index))
    }
}

pub struct PostgresDialect;
impl SqlDialect for PostgresDialect {
    fn column_type(&self, kind: &str) -> &str {
        match kind {
            "real" => "DOUBLE PRECISION",
            "int" => "INT",
            "long_text" => "TEXT",
            _ => "VARCHAR(255)",
        }
    }
    fn name(&self) -> &str {
        "postgres"
    }
    fn placeholder(&self, index: usize) -> String {
        format!("${}", index)
    }
    fn ddl_execution_states(&self) -> &str {
        "CREATE TABLE IF NOT EXISTS execution_states (
            job_id VARCHAR(255) PRIMARY KEY,
            workflow_name VARCHAR(255) NOT NULL,
            status VARCHAR(64) NOT NULL,
            route VARCHAR(512),
            method VARCHAR(32),
            current_step_id VARCHAR(255),
            current_index INT,
            total_steps INT,
            data TEXT,
            output_data TEXT,
            error TEXT,
            started_at VARCHAR(64),
            finished_at VARCHAR(64),
            client_host VARCHAR(255),
            duration_ms DOUBLE PRECISION,
            error_code INT,
            error_type VARCHAR(255),
            status_code INT,
            error_headers TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_exec_states_wf_started ON execution_states(workflow_name, started_at DESC);"
    }
    fn ddl_step_traces(&self) -> &str {
        "CREATE TABLE IF NOT EXISTS step_traces (
            id BIGSERIAL PRIMARY KEY,
            job_id VARCHAR(255) NOT NULL REFERENCES execution_states(job_id) ON DELETE CASCADE,
            step_id VARCHAR(255) NOT NULL,
            activity_name VARCHAR(255),
            status VARCHAR(64) NOT NULL,
            input_payload TEXT,
            output_payload TEXT,
            error_message TEXT,
            started_at VARCHAR(64),
            finished_at VARCHAR(64),
            duration_ms DOUBLE PRECISION
        );
        CREATE INDEX IF NOT EXISTS idx_step_traces_job_id ON step_traces(job_id);"
    }
    fn upsert_execution_state_sql(&self) -> &str {
        "INSERT INTO execution_states (
            job_id, workflow_name, status, route, method,
            current_step_id, current_index, total_steps,
            data, output_data, error, started_at, finished_at,
            client_host, duration_ms, error_code, error_type, status_code, error_headers
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)
        ON CONFLICT (job_id) DO UPDATE SET
            status = EXCLUDED.status,
            route = EXCLUDED.route,
            method = EXCLUDED.method,
            current_step_id = EXCLUDED.current_step_id,
            current_index = EXCLUDED.current_index,
            total_steps = EXCLUDED.total_steps,
            data = EXCLUDED.data,
            output_data = EXCLUDED.output_data,
            error = EXCLUDED.error,
            finished_at = EXCLUDED.finished_at,
            client_host = EXCLUDED.client_host,
            duration_ms = EXCLUDED.duration_ms,
            error_code = EXCLUDED.error_code,
            error_type = EXCLUDED.error_type,
            status_code = EXCLUDED.status_code,
            error_headers = EXCLUDED.error_headers"
    }
    fn insert_step_trace_sql(&self) -> &str {
        "INSERT INTO step_traces (
            job_id, step_id, activity_name, status,
            input_payload, output_payload, error_message,
            started_at, finished_at, duration_ms
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
    }
    fn select_state_sql(&self) -> &str {
        "SELECT job_id, workflow_name, status, route, method,
                current_step_id, current_index, total_steps,
                data, output_data, error, started_at, finished_at,
                client_host, duration_ms, error_code, error_type, status_code, error_headers
         FROM execution_states WHERE job_id = $1"
    }
    fn select_traces_sql(&self) -> &str {
        "SELECT step_id, activity_name, status, input_payload,
                output_payload, error_message, started_at, finished_at, duration_ms
         FROM step_traces WHERE job_id = $1 ORDER BY id ASC"
    }
    fn list_states_sql(&self, has_workflow: bool) -> &str {
        if has_workflow {
            "SELECT job_id FROM execution_states WHERE workflow_name = $1 ORDER BY started_at DESC LIMIT $2"
        } else {
            "SELECT job_id FROM execution_states ORDER BY started_at DESC LIMIT $1"
        }
    }
    fn delete_traces_sql(&self) -> &str {
        "DELETE FROM step_traces WHERE job_id = $1"
    }
}

pub struct MySqlDialect;
impl SqlDialect for MySqlDialect {
    fn ddl_waits(&self) -> String {
        "CREATE TABLE IF NOT EXISTS octopus_waits (
            job_id VARCHAR(255) PRIMARY KEY,
            workflow_name VARCHAR(255) NOT NULL,
            body LONGTEXT NOT NULL,
            taken VARCHAR(64)
        )"
        .to_string()
    }
    fn column_type(&self, kind: &str) -> &str {
        match kind {
            "real" => "DOUBLE",
            "int" => "INT",
            "long_text" => "TEXT",
            _ => "VARCHAR(255)",
        }
    }
    fn name(&self) -> &str {
        "mysql"
    }
    fn placeholder(&self, _index: usize) -> String {
        "?".to_string()
    }
    fn ddl_execution_states(&self) -> &str {
        "CREATE TABLE IF NOT EXISTS execution_states (
            job_id VARCHAR(255) PRIMARY KEY,
            workflow_name VARCHAR(255) NOT NULL,
            status VARCHAR(64) NOT NULL,
            route VARCHAR(512),
            method VARCHAR(32),
            current_step_id VARCHAR(255),
            current_index INT,
            total_steps INT,
            data LONGTEXT,
            output_data LONGTEXT,
            error TEXT,
            started_at VARCHAR(64),
            finished_at VARCHAR(64),
            client_host VARCHAR(255),
            duration_ms DOUBLE,
            error_code INT,
            error_type VARCHAR(255),
            status_code INT,
            error_headers TEXT,
            INDEX idx_exec_states_wf_started (workflow_name, started_at DESC)
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;"
    }
    fn ddl_step_traces(&self) -> &str {
        "CREATE TABLE IF NOT EXISTS step_traces (
            id BIGINT AUTO_INCREMENT PRIMARY KEY,
            job_id VARCHAR(255) NOT NULL,
            step_id VARCHAR(255) NOT NULL,
            activity_name VARCHAR(255),
            status VARCHAR(64) NOT NULL,
            input_payload LONGTEXT,
            output_payload LONGTEXT,
            error_message TEXT,
            started_at VARCHAR(64),
            finished_at VARCHAR(64),
            duration_ms DOUBLE,
            INDEX idx_step_traces_job_id (job_id),
            FOREIGN KEY (job_id) REFERENCES execution_states(job_id) ON DELETE CASCADE
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;"
    }
    fn upsert_execution_state_sql(&self) -> &str {
        "INSERT INTO execution_states (
            job_id, workflow_name, status, route, method,
            current_step_id, current_index, total_steps,
            data, output_data, error, started_at, finished_at,
            client_host, duration_ms, error_code, error_type, status_code, error_headers
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON DUPLICATE KEY UPDATE
            status = VALUES(status),
            route = VALUES(route),
            method = VALUES(method),
            current_step_id = VALUES(current_step_id),
            current_index = VALUES(current_index),
            total_steps = VALUES(total_steps),
            data = VALUES(data),
            output_data = VALUES(output_data),
            error = VALUES(error),
            finished_at = VALUES(finished_at),
            client_host = VALUES(client_host),
            duration_ms = VALUES(duration_ms),
            error_code = VALUES(error_code),
            error_type = VALUES(error_type),
            status_code = VALUES(status_code),
            error_headers = VALUES(error_headers)"
    }
    fn insert_step_trace_sql(&self) -> &str {
        "INSERT INTO step_traces (
            job_id, step_id, activity_name, status,
            input_payload, output_payload, error_message,
            started_at, finished_at, duration_ms
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    }
    fn select_state_sql(&self) -> &str {
        "SELECT job_id, workflow_name, status, route, method,
                current_step_id, current_index, total_steps,
                data, output_data, error, started_at, finished_at,
                client_host, duration_ms, error_code, error_type, status_code, error_headers
         FROM execution_states WHERE job_id = ?"
    }
    fn select_traces_sql(&self) -> &str {
        "SELECT step_id, activity_name, status, input_payload,
                output_payload, error_message, started_at, finished_at, duration_ms
         FROM step_traces WHERE job_id = ? ORDER BY id ASC"
    }
    fn list_states_sql(&self, has_workflow: bool) -> &str {
        if has_workflow {
            "SELECT job_id FROM execution_states WHERE workflow_name = ? ORDER BY started_at DESC LIMIT ?"
        } else {
            "SELECT job_id FROM execution_states ORDER BY started_at DESC LIMIT ?"
        }
    }
    fn delete_traces_sql(&self) -> &str {
        "DELETE FROM step_traces WHERE job_id = ?"
    }
}

pub struct SqlServerDialect;
impl SqlDialect for SqlServerDialect {
    fn ddl_waits(&self) -> String {
        "IF NOT EXISTS (SELECT * FROM sysobjects WHERE name='octopus_waits' and xtype='U')
        BEGIN
            CREATE TABLE octopus_waits (
                job_id NVARCHAR(255) PRIMARY KEY,
                workflow_name NVARCHAR(255) NOT NULL,
                body NVARCHAR(MAX) NOT NULL,
                taken NVARCHAR(64)
            )
        END"
        .to_string()
    }
    fn column_type(&self, kind: &str) -> &str {
        match kind {
            "real" => "FLOAT",
            "int" => "INT",
            "long_text" => "NVARCHAR(MAX)",
            _ => "NVARCHAR(255)",
        }
    }
    fn add_column_sql(&self, table: &str, column: &str, ty: &str) -> String {
        format!("ALTER TABLE {} ADD {} {}", table, column, ty)
    }
    fn name(&self) -> &str {
        "sqlserver"
    }
    fn placeholder(&self, _index: usize) -> String {
        "?".to_string()
    }
    fn ddl_execution_states(&self) -> &str {
        "IF NOT EXISTS (SELECT * FROM sysobjects WHERE name='execution_states' and xtype='U')
        BEGIN
            CREATE TABLE execution_states (
                job_id NVARCHAR(255) PRIMARY KEY,
                workflow_name NVARCHAR(255) NOT NULL,
                status NVARCHAR(64) NOT NULL,
                route NVARCHAR(512),
                method NVARCHAR(32),
                current_step_id NVARCHAR(255),
                current_index INT,
                total_steps INT,
                data NVARCHAR(MAX),
                output_data NVARCHAR(MAX),
                error NVARCHAR(MAX),
                started_at NVARCHAR(64),
                finished_at NVARCHAR(64),
                client_host NVARCHAR(255),
                duration_ms FLOAT,
                error_code INT,
                error_type NVARCHAR(255),
                status_code INT,
                error_headers NVARCHAR(MAX)
            );
            CREATE INDEX idx_exec_states_wf_started ON execution_states(workflow_name, started_at DESC);
        END"
    }
    fn ddl_step_traces(&self) -> &str {
        "IF NOT EXISTS (SELECT * FROM sysobjects WHERE name='step_traces' and xtype='U')
        BEGIN
            CREATE TABLE step_traces (
                id BIGINT IDENTITY(1,1) PRIMARY KEY,
                job_id NVARCHAR(255) NOT NULL FOREIGN KEY REFERENCES execution_states(job_id) ON DELETE CASCADE,
                step_id NVARCHAR(255) NOT NULL,
                activity_name NVARCHAR(255),
                status NVARCHAR(64) NOT NULL,
                input_payload NVARCHAR(MAX),
                output_payload NVARCHAR(MAX),
                error_message NVARCHAR(MAX),
                started_at NVARCHAR(64),
                finished_at NVARCHAR(64),
                duration_ms FLOAT
            );
            CREATE INDEX idx_step_traces_job_id ON step_traces(job_id);
        END"
    }
    fn upsert_execution_state_sql(&self) -> &str {
        "MERGE INTO execution_states AS target
        USING (
            SELECT ? AS job_id, ? AS workflow_name, ? AS status, ? AS route, ? AS method,
                   ? AS current_step_id, ? AS current_index, ? AS total_steps,
                   ? AS data, ? AS output_data, ? AS error, ? AS started_at, ? AS finished_at,
                   ? AS client_host, ? AS duration_ms, ? AS error_code, ? AS error_type, ? AS status_code, ? AS error_headers
        ) AS source
        ON target.job_id = source.job_id
        WHEN MATCHED THEN
            UPDATE SET
                status = source.status,
                route = source.route,
                method = source.method,
                current_step_id = source.current_step_id,
                current_index = source.current_index,
                total_steps = source.total_steps,
                data = source.data,
                output_data = source.output_data,
                error = source.error,
                finished_at = source.finished_at,
                client_host = source.client_host,
                duration_ms = source.duration_ms,
                error_code = source.error_code,
                error_type = source.error_type,
                status_code = source.status_code,
                error_headers = source.error_headers
        WHEN NOT MATCHED THEN
            INSERT (
                job_id, workflow_name, status, route, method,
                current_step_id, current_index, total_steps,
                data, output_data, error, started_at, finished_at,
                client_host, duration_ms, error_code, error_type, status_code, error_headers
            ) VALUES (
                source.job_id, source.workflow_name, source.status, source.route, source.method,
                source.current_step_id, source.current_index, source.total_steps,
                source.data, source.output_data, source.error, source.started_at, source.finished_at,
                source.client_host, source.duration_ms, source.error_code, source.error_type, source.status_code, source.error_headers
            );"
    }
    fn insert_step_trace_sql(&self) -> &str {
        "INSERT INTO step_traces (
            job_id, step_id, activity_name, status,
            input_payload, output_payload, error_message,
            started_at, finished_at, duration_ms
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    }
    fn select_state_sql(&self) -> &str {
        "SELECT job_id, workflow_name, status, route, method,
                current_step_id, current_index, total_steps,
                data, output_data, error, started_at, finished_at,
                client_host, duration_ms, error_code, error_type, status_code, error_headers
         FROM execution_states WHERE job_id = ?"
    }
    fn select_traces_sql(&self) -> &str {
        "SELECT step_id, activity_name, status, input_payload,
                output_payload, error_message, started_at, finished_at, duration_ms
         FROM step_traces WHERE job_id = ? ORDER BY id ASC"
    }
    fn list_states_sql(&self, has_workflow: bool) -> &str {
        // OFFSET/FETCH keeps the parameter order (workflow, limit) the same as the other dialects.
        if has_workflow {
            "SELECT job_id FROM execution_states WHERE workflow_name = ? ORDER BY started_at DESC OFFSET 0 ROWS FETCH NEXT ? ROWS ONLY"
        } else {
            "SELECT job_id FROM execution_states ORDER BY started_at DESC OFFSET 0 ROWS FETCH NEXT ? ROWS ONLY"
        }
    }
    fn delete_traces_sql(&self) -> &str {
        "DELETE FROM step_traces WHERE job_id = ?"
    }
    fn limit_clause(&self, _index: usize) -> String {
        "OFFSET 0 ROWS FETCH NEXT ? ROWS ONLY".to_string()
    }
}

pub struct SqliteDialect;
impl SqlDialect for SqliteDialect {
    fn column_type(&self, kind: &str) -> &str {
        match kind {
            "real" => "REAL",
            "int" => "INTEGER",
            _ => "TEXT",
        }
    }
    fn name(&self) -> &str {
        "sqlite"
    }
    fn placeholder(&self, _index: usize) -> String {
        "?".to_string()
    }
    fn ddl_execution_states(&self) -> &str {
        "CREATE TABLE IF NOT EXISTS execution_states (
            job_id TEXT PRIMARY KEY,
            workflow_name TEXT NOT NULL,
            status TEXT NOT NULL,
            route TEXT,
            method TEXT,
            current_step_id TEXT,
            current_index INTEGER,
            total_steps INTEGER,
            data TEXT,
            output_data TEXT,
            error TEXT,
            started_at TEXT,
            finished_at TEXT,
            client_host TEXT,
            duration_ms REAL,
            error_code INTEGER,
            error_type TEXT,
            status_code INTEGER,
            error_headers TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_exec_states_wf_started ON execution_states(workflow_name, started_at DESC);"
    }
    fn ddl_step_traces(&self) -> &str {
        "CREATE TABLE IF NOT EXISTS step_traces (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            job_id TEXT NOT NULL,
            step_id TEXT NOT NULL,
            activity_name TEXT,
            status TEXT NOT NULL,
            input_payload TEXT,
            output_payload TEXT,
            error_message TEXT,
            started_at TEXT,
            finished_at TEXT,
            duration_ms REAL,
            FOREIGN KEY (job_id) REFERENCES execution_states(job_id)
        );
        CREATE INDEX IF NOT EXISTS idx_step_traces_job_id ON step_traces(job_id);"
    }
    fn upsert_execution_state_sql(&self) -> &str {
        "INSERT INTO execution_states (
            job_id, workflow_name, status, route, method,
            current_step_id, current_index, total_steps,
            data, output_data, error, started_at, finished_at,
            client_host, duration_ms, error_code, error_type, status_code, error_headers
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(job_id) DO UPDATE SET
            status=excluded.status,
            route=excluded.route,
            method=excluded.method,
            current_step_id=excluded.current_step_id,
            current_index=excluded.current_index,
            total_steps=excluded.total_steps,
            data=excluded.data,
            output_data=excluded.output_data,
            error=excluded.error,
            finished_at=excluded.finished_at,
            client_host=excluded.client_host,
            duration_ms=excluded.duration_ms,
            error_code=excluded.error_code,
            error_type=excluded.error_type,
            status_code=excluded.status_code,
            error_headers=excluded.error_headers"
    }
    fn insert_step_trace_sql(&self) -> &str {
        "INSERT INTO step_traces (
            job_id, step_id, activity_name, status,
            input_payload, output_payload, error_message,
            started_at, finished_at, duration_ms
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    }
    fn select_state_sql(&self) -> &str {
        "SELECT job_id, workflow_name, status, route, method,
                current_step_id, current_index, total_steps,
                data, output_data, error, started_at, finished_at,
                client_host, duration_ms, error_code, error_type, status_code, error_headers
         FROM execution_states WHERE job_id = ?"
    }
    fn select_traces_sql(&self) -> &str {
        "SELECT step_id, activity_name, status, input_payload,
                output_payload, error_message, started_at, finished_at, duration_ms
         FROM step_traces WHERE job_id = ? ORDER BY id ASC"
    }
    fn list_states_sql(&self, has_workflow: bool) -> &str {
        if has_workflow {
            "SELECT job_id FROM execution_states WHERE workflow_name = ? ORDER BY started_at DESC LIMIT ?"
        } else {
            "SELECT job_id FROM execution_states ORDER BY started_at DESC LIMIT ?"
        }
    }
    fn delete_traces_sql(&self) -> &str {
        "DELETE FROM step_traces WHERE job_id = ?"
    }
}

/// Persists executions to a SQL database, with an in-process write-through
/// copy that serves live events and keeps the engine running when the
/// database is unreachable.
pub struct RelationalStateStore {
    dialect: Box<dyn SqlDialect>,
    backend: Option<Arc<dyn SqlBackend>>,
    cache: Arc<InMemoryStateStore>,
    degraded: AtomicBool,
}

impl RelationalStateStore {
    /// A store without a database connection: it keeps jobs in memory only.
    pub fn new(dialect: Option<Box<dyn SqlDialect>>) -> Arc<Self> {
        Arc::new(Self::build(dialect, None))
    }

    /// A store backed by `backend`; creates the tables if they don't exist.
    pub fn with_backend(
        dialect: Box<dyn SqlDialect>,
        backend: Arc<dyn SqlBackend>,
    ) -> Result<Arc<Self>, String> {
        backend
            .exec_batch(dialect.ddl_execution_states())
            .map_err(|e| format!("creating execution_states: {}", e))?;
        backend
            .exec_batch(dialect.ddl_step_traces())
            .map_err(|e| format!("creating step_traces: {}", e))?;
        backend
            .exec_batch(&dialect.ddl_waits())
            .map_err(|e| format!("creating octopus_waits: {}", e))?;
        for (table, column, kind) in ADDED_COLUMNS {
            // A probe that fails names a column the table lacks.
            let probe = format!("SELECT {} FROM {} WHERE 1 = 0", column, table);
            if backend.query(&probe, &[]).is_err() {
                backend
                    .exec_batch(&dialect.add_column_sql(table, column, dialect.column_type(kind)))
                    .map_err(|e| format!("adding {}.{}: {}", table, column, e))?;
            }
        }
        Ok(Arc::new(Self::build(Some(dialect), Some(backend))))
    }

    fn build(dialect: Option<Box<dyn SqlDialect>>, backend: Option<Arc<dyn SqlBackend>>) -> Self {
        Self {
            dialect: dialect.unwrap_or_else(|| Box::new(SqliteDialect)),
            backend,
            cache: InMemoryStateStore::new(),
            degraded: AtomicBool::new(false),
        }
    }

    pub fn dialect(&self) -> &dyn SqlDialect {
        self.dialect.as_ref()
    }

    pub fn is_persistent(&self) -> bool {
        self.backend.is_some()
    }

    fn report<T>(&self, op: &str, res: Result<T, String>) -> Result<T, String> {
        match &res {
            Ok(_) => {
                if self.degraded.swap(false, Ordering::Relaxed) {
                    eprintln!(
                        "✅ [RELATIONAL STORE] {} connection recovered",
                        self.dialect.name()
                    );
                }
            }
            Err(e) => {
                if !self.degraded.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "⚠️ [RELATIONAL STORE] {} {} failed, serving from memory until it recovers: {}",
                        self.dialect.name(),
                        op,
                        e
                    );
                }
            }
        }
        res
    }

    fn save_statements(&self, state: &ExecutionState) -> Vec<SqlStatement> {
        let d = &self.dialect;
        let output = state
            .output_data
            .as_ref()
            .map(|o| SqlValue::Text(json::map_to_json(o)))
            .unwrap_or(SqlValue::Null);
        let mut stmts = vec![
            (
                d.upsert_execution_state_sql().to_string(),
                vec![
                    SqlValue::text(&state.job_id),
                    SqlValue::text(&state.workflow_name),
                    SqlValue::text(state.status.as_str()),
                    SqlValue::text(&state.route),
                    SqlValue::text(&state.method),
                    SqlValue::text(&state.current_step_id),
                    SqlValue::Int(state.current_index as i64),
                    SqlValue::Int(state.total_steps as i64),
                    SqlValue::Text(json::map_to_json(&state.data)),
                    output,
                    SqlValue::opt_text(state.error.as_deref()),
                    SqlValue::text(&state.started_at),
                    SqlValue::opt_text(state.finished_at.as_deref()),
                    SqlValue::text(&state.client_host),
                    SqlValue::Float(state.duration_ms),
                    state
                        .error_code
                        .map(|c| SqlValue::Int(c as i64))
                        .unwrap_or(SqlValue::Null),
                    SqlValue::opt_text(state.error_type.as_deref()),
                    state
                        .status_code
                        .map(|c| SqlValue::Int(c as i64))
                        .unwrap_or(SqlValue::Null),
                    headers_to_sql(&state.error_headers),
                ],
            ),
            (
                d.delete_traces_sql().to_string(),
                vec![SqlValue::text(&state.job_id)],
            ),
        ];
        for tr in &state.traces {
            stmts.push((
                d.insert_step_trace_sql().to_string(),
                vec![
                    SqlValue::text(&state.job_id),
                    SqlValue::text(&tr.step_id),
                    SqlValue::text(&tr.activity_name),
                    SqlValue::text(&tr.status),
                    SqlValue::Text(json::map_to_json(&tr.input_payload)),
                    SqlValue::Text(json::map_to_json(&tr.output_payload)),
                    SqlValue::text(&tr.error_message),
                    SqlValue::text(&tr.started_at),
                    SqlValue::text(&tr.finished_at),
                    SqlValue::Float(tr.duration_ms),
                ],
            ));
        }
        stmts
    }

    fn state_from_row(row: &SqlRow) -> ExecutionState {
        let col = |i: usize| row.get(i).cloned().unwrap_or(SqlValue::Null);
        let non_empty = |v: SqlValue| v.as_opt_string().filter(|s| !s.is_empty());
        ExecutionState {
            job_id: col(0).as_string(),
            workflow_name: col(1).as_string(),
            status: ExecutionStatus::from_str(&col(2).as_string()),
            route: col(3).as_string(),
            method: col(4).as_string(),
            current_step_id: col(5).as_string(),
            current_index: col(6).as_i64().unwrap_or(0).max(0) as usize,
            total_steps: col(7).as_i64().unwrap_or(0).max(0) as usize,
            data: parse_map(&col(8)),
            output_data: non_empty(col(9)).map(|s| parse_map(&SqlValue::Text(s))),
            traces: Vec::new(),
            error: non_empty(col(10)),
            started_at: col(11).as_string(),
            finished_at: non_empty(col(12)),
            client_host: col(13).as_string(),
            duration_ms: col(14).as_f64().unwrap_or(0.0),
            error_code: col(15).as_i64().map(|c| c as i32),
            error_type: non_empty(col(16)),
            status_code: col(17).as_i64().map(|c| c as i32),
            route_status_code: None,
            error_headers: headers_from_sql(&col(18)),
            route_output: None,
        }
    }

    fn trace_from_row(row: &[SqlValue]) -> StepExecutionTrace {
        let col = |i: usize| row.get(i).cloned().unwrap_or(SqlValue::Null);
        StepExecutionTrace {
            step_id: col(0).as_string(),
            activity_name: col(1).as_string(),
            status: col(2).as_string(),
            is_async: false,
            input_payload: parse_map(&col(3)),
            output_payload: parse_map(&col(4)),
            error_message: col(5).as_string(),
            attempts: 0,
            started_at: col(6).as_string(),
            finished_at: col(7).as_string(),
            duration_ms: col(8).as_f64().unwrap_or(0.0),
        }
    }

    /// The SQL schema has no columns for `is_async` / `attempts`; restore them
    /// from this process's copy when it holds the same steps.
    fn enrich(&self, state: &mut ExecutionState) {
        let Ok(local) = self.cache.get_state(&state.job_id) else {
            return;
        };
        for (tr, loc) in state.traces.iter_mut().zip(local.traces.iter()) {
            if tr.step_id == loc.step_id {
                tr.is_async = loc.is_async;
                tr.attempts = loc.attempts;
            }
        }
    }

    fn load_states(
        &self,
        backend: &Arc<dyn SqlBackend>,
        workflow_name: &str,
        limit: usize,
    ) -> Result<Vec<ExecutionState>, String> {
        let d = &self.dialect;
        let filter = !workflow_name.is_empty() && !workflow_name.eq_ignore_ascii_case("ALL");
        let mut params = Vec::new();
        let mut sql = format!("SELECT {} FROM execution_states", STATE_COLUMNS);
        if filter {
            params.push(SqlValue::text(workflow_name));
            sql.push_str(&format!(" WHERE workflow_name = {}", d.placeholder(1)));
        }
        params.push(SqlValue::Int(limit as i64));
        sql.push_str(&format!(
            " ORDER BY started_at DESC {}",
            d.limit_clause(params.len())
        ));
        let rows = backend.query(&sql, &params)?;
        let mut states: Vec<ExecutionState> = rows.iter().map(Self::state_from_row).collect();
        if states.is_empty() {
            return Ok(states);
        }

        // One query for every listed job's traces instead of one per job.
        let ids: Vec<SqlValue> = states.iter().map(|s| SqlValue::text(&s.job_id)).collect();
        let marks: Vec<String> = (1..=ids.len()).map(|i| d.placeholder(i)).collect();
        let trace_sql = format!(
            "SELECT job_id, {} FROM step_traces WHERE job_id IN ({}) ORDER BY id ASC",
            TRACE_COLUMNS,
            marks.join(", ")
        );
        let mut by_job: HashMap<String, Vec<StepExecutionTrace>> = HashMap::new();
        for row in backend.query(&trace_sql, &ids)? {
            let job = row.first().map(|v| v.as_string()).unwrap_or_default();
            by_job
                .entry(job)
                .or_default()
                .push(Self::trace_from_row(&row[1..]));
        }
        for st in &mut states {
            st.traces = by_job.remove(&st.job_id).unwrap_or_default();
            self.enrich(st);
        }
        Ok(states)
    }

    fn load_state(
        &self,
        backend: &Arc<dyn SqlBackend>,
        job_id: &str,
    ) -> Result<Option<ExecutionState>, String> {
        let params = [SqlValue::text(job_id)];
        let rows = backend.query(self.dialect.select_state_sql(), &params)?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let mut st = Self::state_from_row(row);
        st.traces = backend
            .query(self.dialect.select_traces_sql(), &params)?
            .iter()
            .map(|r| Self::trace_from_row(r))
            .collect();
        self.enrich(&mut st);
        Ok(Some(st))
    }
}

/// An `exceptions` entry's `headers` (the tutorial's D26), as a JSON object;
/// null when there are none.
pub(crate) fn headers_to_sql(headers: &std::collections::BTreeMap<String, String>) -> SqlValue {
    if headers.is_empty() {
        return SqlValue::Null;
    }
    let obj: ValueMap = headers
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    SqlValue::Text(json::map_to_json(&obj))
}

/// The headers [`headers_to_sql`] wrote; none for null or a value that isn't
/// a JSON object of strings (a row saved before the column).
pub(crate) fn headers_from_sql(v: &SqlValue) -> std::collections::BTreeMap<String, String> {
    parse_map(v)
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
        .collect()
}

fn parse_map(v: &SqlValue) -> ValueMap {
    match v {
        SqlValue::Text(s) if !s.is_empty() => match json::parse(s) {
            Ok(Value::Object(m)) => m,
            _ => ValueMap::new(),
        },
        _ => ValueMap::new(),
    }
}

impl IStateStore for RelationalStateStore {
    fn save_state(&self, state: ExecutionState) -> Result<(), String> {
        let stmts = self.backend.as_ref().map(|_| self.save_statements(&state));
        self.cache.save_state(state)?;
        match (&self.backend, stmts) {
            (Some(backend), Some(stmts)) => self.report("save", backend.transaction(&stmts)),
            _ => Ok(()),
        }
    }

    fn get_state(&self, job_id: &str) -> Result<ExecutionState, String> {
        if let Some(backend) = &self.backend {
            if let Ok(Some(st)) = self.report("read", self.load_state(backend, job_id)) {
                return Ok(st);
            }
        }
        self.cache.get_state(job_id)
    }

    fn list_states(
        &self,
        workflow_name: &str,
        limit: usize,
    ) -> Result<Vec<ExecutionState>, String> {
        let limit = if limit == 0 { 100 } else { limit };
        if let Some(backend) = &self.backend {
            if let Ok(states) = self.report("list", self.load_states(backend, workflow_name, limit))
            {
                return Ok(states);
            }
        }
        self.cache.list_states(workflow_name, limit)
    }

    fn publish_event(&self, job_id: &str, event: LiveEvent) -> Result<(), String> {
        self.cache.publish_event(job_id, event)
    }

    fn has_listeners(&self, job_id: &str) -> bool {
        self.cache.has_listeners(job_id)
    }

    fn subscribe_events(
        &self,
        job_id: &str,
    ) -> Result<crate::domain::ports::EventSubscription, String> {
        self.cache.subscribe_events(job_id)
    }

    fn waits(&self) -> Option<&dyn IWaitStore> {
        self.backend.as_ref().map(|_| self as &dyn IWaitStore)
    }

    fn close(&self) {
        if let Some(backend) = &self.backend {
            backend.close();
        }
    }
}

impl RelationalStateStore {
    fn wait_backend(&self) -> Result<&Arc<dyn SqlBackend>, String> {
        self.backend
            .as_ref()
            .ok_or_else(|| "no database to keep waits in".to_string())
    }
}

impl IWaitStore for RelationalStateStore {
    fn save_wait(&self, job_id: &str, workflow_name: &str, body: &str) -> Result<(), String> {
        let d = &self.dialect;
        let id = SqlValue::text(job_id);
        let stmts = vec![
            (
                format!(
                    "DELETE FROM octopus_waits WHERE job_id = {}",
                    d.placeholder(1)
                ),
                vec![id.clone()],
            ),
            (
                format!(
                    "INSERT INTO octopus_waits (job_id, workflow_name, body) VALUES ({}, {}, {})",
                    d.placeholder(1),
                    d.placeholder(2),
                    d.placeholder(3)
                ),
                vec![id, SqlValue::text(workflow_name), SqlValue::text(body)],
            ),
        ];
        self.wait_backend()?.transaction(&stmts)
    }

    fn take_wait(&self, job_id: &str) -> Result<Option<String>, String> {
        let backend = self.wait_backend()?;
        let d = &self.dialect;
        // Claim it with a token of our own, then see whose token it holds:
        // of several engines taking it at once, one sees its own.
        let token = crate::crypto::new_job_id();
        backend.transaction(&[(
            format!(
                "UPDATE octopus_waits SET taken = {} WHERE job_id = {} AND taken IS NULL",
                d.placeholder(1),
                d.placeholder(2)
            ),
            vec![SqlValue::text(&token), SqlValue::text(job_id)],
        )])?;
        let rows = backend.query(
            &format!(
                "SELECT body, taken FROM octopus_waits WHERE job_id = {}",
                d.placeholder(1)
            ),
            &[SqlValue::text(job_id)],
        )?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        if row.get(1).and_then(|v| v.as_opt_string()).as_deref() != Some(token.as_str()) {
            return Ok(None);
        }
        let body = row.first().map(|v| v.as_string()).unwrap_or_default();
        backend.transaction(&[(
            format!(
                "DELETE FROM octopus_waits WHERE job_id = {} AND taken = {}",
                d.placeholder(1),
                d.placeholder(2)
            ),
            vec![SqlValue::text(job_id), SqlValue::text(&token)],
        )])?;
        Ok(Some(body))
    }

    fn list_waits(&self) -> Result<Vec<String>, String> {
        let rows = self
            .wait_backend()?
            .query("SELECT body FROM octopus_waits WHERE taken IS NULL", &[])?;
        Ok(rows
            .iter()
            .filter_map(|r| r.first().map(|v| v.as_string()))
            .collect())
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::adapters::outbound::sql_backend;

    #[test]
    fn a_sqlite_store_keeps_waits() {
        let dir = std::env::temp_dir().join(format!("octopus-waits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("waits.sqlite");
        let _ = std::fs::remove_file(&path);
        let backend = sql_backend::connect("sqlite", &path.to_string_lossy(), 4).unwrap();
        let store = RelationalStateStore::with_backend(Box::new(SqliteDialect), backend).unwrap();
        assert!(store.waits().is_some());
        crate::adapters::outbound::check_wait_store(store);
        // Without a database, a store keeps no waits.
        assert!(RelationalStateStore::new(None).waits().is_none());
    }

    #[test]
    fn the_sqlite_files_a_store_has_open_are_listed() {
        let dir = std::env::temp_dir().join(format!("octopus-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        // A path with `..` in it, listed as the OS resolves it.
        let roundabout = dir
            .join("..")
            .join(dir.file_name().unwrap())
            .join("jobs.sqlite");
        let listed = || {
            let want = std::fs::canonicalize(&path).unwrap();
            sql_backend::open_sqlite_files()
                .iter()
                .filter(|f| std::fs::canonicalize(f).ok().as_ref() == Some(&want))
                .count()
        };
        let a = sql_backend::connect("sqlite", &roundabout.to_string_lossy(), 4).unwrap();
        let b = sql_backend::connect("sqlite", &format!("sqlite://{}", path.display()), 4).unwrap();
        assert_eq!(listed(), 1, "{:?}", sql_backend::open_sqlite_files());
        drop(a);
        assert_eq!(listed(), 1, "still open in b");
        // Closed (D41), it's let go of, and opened again when used.
        b.close();
        assert_eq!(listed(), 0);
        assert!(b.query("SELECT 1", &[]).is_ok());
        assert_eq!(listed(), 1);
        drop(b);
        assert_eq!(listed(), 0);
        // An in-memory database has no file. (Not by the list's length:
        // tests running alongside open and close their own files.)
        let mem = sql_backend::connect("sqlite", ":memory:", 1).unwrap();
        let files = sql_backend::open_sqlite_files();
        assert!(!files.iter().any(|f| f.contains(":memory:")), "{files:?}");
        // Closing an in-memory database would lose it: it stays open.
        mem.exec_batch("CREATE TABLE t (x INTEGER)").unwrap();
        mem.close();
        assert!(mem.query("SELECT COUNT(*) FROM t", &[]).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_database_from_before_the_newer_columns_gets_them() {
        let dir = std::env::temp_dir().join(format!("octopus-old-schema-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("old.sqlite");
        let _ = std::fs::remove_file(&path);
        let dsn = path.to_string_lossy().into_owned();

        // The schema as it was before client_host, duration_ms, error_code,
        // error_type and status_code.
        let old = sql_backend::connect("sqlite", &dsn, 1).unwrap();
        old.exec_batch(
            "CREATE TABLE execution_states (job_id TEXT PRIMARY KEY, workflow_name TEXT, status TEXT, \
             route TEXT, method TEXT, current_step_id TEXT, current_index INTEGER, total_steps INTEGER, \
             data TEXT, output_data TEXT, error TEXT, started_at TEXT, finished_at TEXT);
             CREATE TABLE step_traces (id INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT, step_id TEXT, \
             activity_name TEXT, status TEXT, input_payload TEXT, output_payload TEXT, error_message TEXT, \
             started_at TEXT, finished_at TEXT);",
        )
        .unwrap();
        drop(old);

        let backend = sql_backend::connect("sqlite", &dsn, 1).unwrap();
        let store =
            RelationalStateStore::with_backend(Box::new(SqliteDialect), backend.clone()).unwrap();
        let mut state = ExecutionState {
            job_id: "job-old".to_string(),
            workflow_name: "wf".to_string(),
            client_host: "10.0.0.7".to_string(),
            duration_ms: 12.5,
            error_type: Some("Boom".to_string()),
            status_code: Some(201),
            error_headers: [("Retry-After".to_string(), "30".to_string())].into(),
            ..Default::default()
        };
        state.traces.push(StepExecutionTrace {
            step_id: "a".to_string(),
            duration_ms: 3.0,
            ..Default::default()
        });
        store.save_state(state).unwrap();

        // Read back from the database, not the store's memory copy.
        let rows = backend
            .query("SELECT client_host, duration_ms, error_type, status_code, error_headers FROM execution_states WHERE job_id = 'job-old'", &[])
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], SqlValue::Text("10.0.0.7".to_string()));
        assert_eq!(rows[0][3], SqlValue::Int(201));
        assert_eq!(
            rows[0][4],
            SqlValue::Text(r#"{"Retry-After":"30"}"#.to_string())
        );
        let traces = backend
            .query(
                "SELECT duration_ms FROM step_traces WHERE job_id = 'job-old'",
                &[],
            )
            .unwrap();
        assert_eq!(traces, vec![vec![SqlValue::Float(3.0)]]);

        // Opening it again changes nothing.
        RelationalStateStore::with_backend(Box::new(SqliteDialect), backend).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_entrys_headers_are_kept_with_the_job() {
        // The tutorial's D26: the core answers a stored job with its entry's
        // headers, so the store keeps them.
        let dir = std::env::temp_dir().join(format!("octopus-headers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        let _ = std::fs::remove_file(&path);
        let dsn = path.to_string_lossy().into_owned();
        let open = || {
            RelationalStateStore::with_backend(
                Box::new(SqliteDialect),
                sql_backend::connect("sqlite", &dsn, 1).unwrap(),
            )
            .unwrap()
        };
        let state = ExecutionState {
            job_id: "job-404".to_string(),
            workflow_name: "shop".to_string(),
            status: ExecutionStatus::Failed,
            error_code: Some(404),
            error_headers: [("X-Shop-Hint".to_string(), "see-the-catalog".to_string())].into(),
            ..Default::default()
        };
        open().save_state(state).unwrap();
        // Another store on the file: what it reads is the database's.
        let read = open().get_state("job-404").unwrap();
        assert_eq!(
            read.error_headers.get("X-Shop-Hint").map(String::as_str),
            Some("see-the-catalog")
        );
        // A job without headers reads back without any.
        open()
            .save_state(ExecutionState {
                job_id: "job-200".to_string(),
                workflow_name: "shop".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert!(open()
            .get_state("job-200")
            .unwrap()
            .error_headers
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
