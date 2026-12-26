//! Database drivers behind the relational state store.
//!
//! Each backend speaks the dialect's SQL as written ("?" or "$n" placeholders)
//! and exchanges values as [`SqlValue`], so the store stays driver-agnostic.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const DEFAULT_POOL_SIZE: usize = 8;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Upper bound for one statement or transaction where the driver supports it.
#[allow(dead_code)]
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Runs a blocking connect on its own thread and gives up after `timeout`.
/// Driver timeouts only cover opening the TCP socket; a server (or a port
/// proxy such as Docker's) that accepts and then stalls in the handshake
/// would otherwise block the caller for minutes. On timeout the attempt is
/// abandoned and finishes, or fails, on its own thread.
#[allow(dead_code)]
pub(crate) fn within<T: Send + 'static>(
    timeout: Duration,
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("octopus-db-connect".to_string())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(timeout)
        .unwrap_or_else(|_| Err(format!("connect timeout after {:?}", timeout)))
}

#[derive(Clone, Debug, PartialEq)]
pub enum SqlValue {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
}

impl SqlValue {
    pub fn text(s: &str) -> Self {
        SqlValue::Text(s.to_string())
    }

    pub fn opt_text(s: Option<&str>) -> Self {
        s.map(SqlValue::text).unwrap_or(SqlValue::Null)
    }

    pub fn as_string(&self) -> String {
        match self {
            SqlValue::Null => String::new(),
            SqlValue::Int(i) => i.to_string(),
            SqlValue::Float(f) => f.to_string(),
            SqlValue::Text(s) => s.clone(),
        }
    }

    pub fn as_opt_string(&self) -> Option<String> {
        match self {
            SqlValue::Null => None,
            other => Some(other.as_string()),
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            SqlValue::Int(i) => Some(*i),
            SqlValue::Float(f) => Some(*f as i64),
            SqlValue::Text(s) => s.trim().parse().ok(),
            SqlValue::Null => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            SqlValue::Int(i) => Some(*i as f64),
            SqlValue::Float(f) => Some(*f),
            SqlValue::Text(s) => s.trim().parse().ok(),
            SqlValue::Null => None,
        }
    }
}

pub type SqlRow = Vec<SqlValue>;
pub type SqlStatement = (String, Vec<SqlValue>);

pub trait SqlBackend: Send + Sync {
    /// Runs a script of one or more statements without parameters (DDL).
    fn exec_batch(&self, sql: &str) -> Result<(), String>;
    /// Runs the statements in order inside a single transaction.
    fn transaction(&self, statements: &[SqlStatement]) -> Result<(), String>;
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>, String>;
    /// Lets go of the database's file (D41): SQLite closes its connection,
    /// and the next call opens it again. The others keep their pools.
    fn close(&self) {}
}

// ============================================================================
// Connection pool shared by the blocking drivers
// ============================================================================

// Unused only in a build with no database driver compiled in.
#[allow(dead_code)]
pub(crate) struct Pool<C> {
    idle: Mutex<(Vec<C>, usize)>,
    available: Condvar,
    max: usize,
    connect: Box<dyn Fn() -> Result<C, String> + Send + Sync>,
}

#[allow(dead_code)]
impl<C: Send> Pool<C> {
    pub(crate) fn new(
        max: usize,
        connect: Box<dyn Fn() -> Result<C, String> + Send + Sync>,
    ) -> Self {
        Self {
            idle: Mutex::new((Vec::new(), 0)),
            available: Condvar::new(),
            max: max.max(1),
            connect,
        }
    }

    /// Checks out a connection, runs `f`, and returns the connection to the
    /// pool. A connection whose call failed is dropped so the next caller
    /// reconnects instead of reusing a broken socket.
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut C) -> Result<T, String>) -> Result<T, String> {
        let mut conn = {
            let mut guard = self.idle.lock().unwrap();
            loop {
                if let Some(c) = guard.0.pop() {
                    break c;
                }
                if guard.1 < self.max {
                    guard.1 += 1;
                    drop(guard);
                    match (self.connect)() {
                        Ok(c) => break c,
                        Err(e) => {
                            self.idle.lock().unwrap().1 -= 1;
                            self.available.notify_one();
                            return Err(e);
                        }
                    }
                }
                guard = self.available.wait(guard).unwrap();
            }
        };
        let res = f(&mut conn);
        let mut guard = self.idle.lock().unwrap();
        if res.is_ok() {
            guard.0.push(conn);
        } else {
            guard.1 -= 1;
        }
        drop(guard);
        self.available.notify_one();
        res
    }
}

#[allow(dead_code)]
fn split_statements(script: &str) -> impl Iterator<Item = &str> {
    script.split(';').map(str::trim).filter(|s| !s.is_empty())
}

/// Rewrites "?" placeholders as "@P1", "@P2", ... for SQL Server.
pub fn number_placeholders(sql: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 16);
    let mut n = 0;
    for ch in sql.chars() {
        if ch == '?' {
            n += 1;
            out.push_str(prefix);
            out.push_str(&n.to_string());
        } else {
            out.push(ch);
        }
    }
    out
}

/// Opens a backend for `dialect` ("postgres", "mysql", "sqlserver", "sqlite").
/// Fails fast when the driver was not compiled in or the server is unreachable.
pub fn connect(dialect: &str, dsn: &str, pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
    let pool_size = if pool_size == 0 {
        DEFAULT_POOL_SIZE
    } else {
        pool_size
    };
    match dialect {
        "postgres" => postgres_backend::connect(dsn, pool_size),
        "mysql" => mysql_backend::connect(dsn, pool_size),
        "sqlserver" => mssql_backend::connect(dsn, pool_size),
        "sqlite" => sqlite_backend::connect(dsn),
        other => Err(format!("unsupported SQL dialect '{}'", other)),
    }
}

// ============================================================================
// PostgreSQL (postgres crate)
// ============================================================================

#[cfg(feature = "postgres")]
mod postgres_backend {
    use super::super::db_tls::{pg_client_config, split_pg_tls, PgSslMode};
    use super::*;
    use std::collections::HashMap;
    use std::future::Future;
    use tokio::task::JoinHandle;
    use tokio_postgres::config::SslMode;
    use tokio_postgres::types::{ToSql, Type};
    use tokio_postgres::{Client, Config, NoTls, Row, Statement};
    use tokio_postgres_rustls::MakeRustlsConnect;

    /// libpq's keepalive idle time, which the driver uses when the DSN sets none.
    const DRIVER_KEEPALIVES_IDLE: Duration = Duration::from_secs(2 * 60 * 60);

    /// How long one round trip may take before the client gives up on the
    /// connection: the server's `statement_timeout` and a margin, so that the
    /// server's own cancel, which keeps the session usable, comes first.
    const CLIENT_TIMEOUT: Duration = Duration::from_secs(QUERY_TIMEOUT.as_secs() + 5);

    struct Conn {
        client: Client,
        /// Reads and writes the socket for `client`.
        driver: JoinHandle<()>,
        statements: HashMap<String, Statement>,
        /// How long a round trip may take (`CLIENT_TIMEOUT`).
        limit: Duration,
        /// Set when a round trip got no answer in time (and while opening).
        timed_out: bool,
    }

    impl Drop for Conn {
        /// A connection that timed out may be waiting on a server that won't
        /// answer: stopping its driver closes the socket now. Any other
        /// connection ends its session normally when `client` is dropped.
        fn drop(&mut self) {
            if self.timed_out {
                self.driver.abort();
            }
        }
    }

    enum Fail {
        Db(String),
        Timeout,
    }

    /// One round trip, or `Fail::Timeout` after `limit`.
    async fn bounded<T>(
        limit: Duration,
        round_trip: impl Future<Output = Result<T, tokio_postgres::Error>>,
    ) -> Result<T, Fail> {
        match tokio::time::timeout(limit, round_trip).await {
            Ok(res) => res.map_err(|e| Fail::Db(pg_err(e))),
            Err(_) => Err(Fail::Timeout),
        }
    }

    impl Conn {
        /// The result of a round trip on this connection; a timeout marks it
        /// to be closed (the pool drops a connection whose call failed).
        fn note<T>(&mut self, res: Result<T, Fail>) -> Result<T, String> {
            res.map_err(|f| match f {
                Fail::Db(msg) => msg,
                Fail::Timeout => {
                    self.timed_out = true;
                    format!("the Postgres server didn't answer within {:?}", self.limit)
                }
            })
        }

        async fn prepare(&mut self, sql: &str) -> Result<Statement, String> {
            if let Some(st) = self.statements.get(sql) {
                return Ok(st.clone());
            }
            let res = bounded(self.limit, self.client.prepare(sql)).await;
            let st = self.note(res)?;
            self.statements.insert(sql.to_string(), st.clone());
            Ok(st)
        }

        async fn batch(&mut self, sql: &str) -> Result<(), String> {
            let res = bounded(self.limit, self.client.batch_execute(sql)).await;
            self.note(res)
        }

        async fn run(&mut self, sql: &str, params: &[SqlValue]) -> Result<Vec<Row>, String> {
            let st = self.prepare(sql).await?;
            let bound: Vec<Box<dyn ToSql + Sync>> = st
                .params()
                .iter()
                .zip(params)
                .map(|(ty, v)| bind(ty, v))
                .collect();
            let refs: Vec<&(dyn ToSql + Sync)> = bound.iter().map(|b| b.as_ref()).collect();
            let res = bounded(self.limit, self.client.query(&st, &refs)).await;
            self.note(res)
        }
    }

    /// The server's message (`to_string` says only "db error"), or the
    /// error and its causes.
    fn pg_err(e: tokio_postgres::Error) -> String {
        if let Some(db) = e.as_db_error() {
            return format!(
                "{}: {} (SQLSTATE {})",
                db.severity(),
                db.message(),
                db.code().code()
            );
        }
        let mut out = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(cause) = source {
            out.push_str(": ");
            out.push_str(&cause.to_string());
            source = cause.source();
        }
        out
    }

    struct PostgresBackend {
        pool: Pool<Conn>,
        rt: Arc<tokio::runtime::Runtime>,
    }

    /// Connects, starts the driver and, unless the DSN sets its own, the
    /// session's `statement_timeout`, all within `CONNECT_TIMEOUT`.
    async fn open(
        config: Config,
        tls: Option<MakeRustlsConnect>,
        set_statement_timeout: bool,
        limit: Duration,
    ) -> Result<Conn, String> {
        let open = async {
            let (client, driver) = match tls {
                Some(tls) => {
                    let (client, conn) = config.connect(tls).await.map_err(pg_err)?;
                    (
                        client,
                        tokio::spawn(async move {
                            let _ = conn.await;
                        }),
                    )
                }
                None => {
                    let (client, conn) = config.connect(NoTls).await.map_err(pg_err)?;
                    (
                        client,
                        tokio::spawn(async move {
                            let _ = conn.await;
                        }),
                    )
                }
            };
            let mut conn = Conn {
                client,
                driver,
                statements: HashMap::new(),
                limit,
                timed_out: true,
            };
            if set_statement_timeout {
                conn.client
                    .batch_execute(&format!(
                        "SET statement_timeout = {}",
                        QUERY_TIMEOUT.as_millis()
                    ))
                    .await
                    .map_err(pg_err)?;
            }
            conn.timed_out = false;
            Ok(conn)
        };
        tokio::time::timeout(CONNECT_TIMEOUT, open)
            .await
            .map_err(|_| format!("connect timeout after {:?}", CONNECT_TIMEOUT))?
    }

    /// TLS as libpq's `sslmode` says (see `db_tls`); without one, TLS when
    /// the server offers it.
    ///
    /// No save waits on the server for long. Unless the DSN says otherwise:
    /// - each new connection runs `SET statement_timeout` to `QUERY_TIMEOUT`,
    ///   so the server cancels a statement that runs, or waits for a lock,
    ///   longer than that. It is a `SET`, not the startup `options`, which
    ///   PgBouncer refuses by default;
    /// - a dead server or network is noticed by TCP: keepalive probes after
    ///   15 s idle, 5 s apart, 3 of them, and on Linux `tcp_user_timeout`;
    /// - and whatever the DSN says, the client gives up on a round trip after
    ///   `CLIENT_TIMEOUT` and closes that connection, which also covers a
    ///   server process that hangs while its host still answers TCP.
    pub fn connect(dsn: &str, pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
        connect_with(dsn, pool_size, CLIENT_TIMEOUT)
    }

    /// `connect`, with the client's round-trip limit as a parameter.
    pub(super) fn connect_with(
        dsn: &str,
        pool_size: usize,
        limit: Duration,
    ) -> Result<Arc<dyn SqlBackend>, String> {
        let (dsn, tls) = split_pg_tls(dsn)?;
        let mut config: Config = dsn.parse().map_err(|e| format!("invalid DSN: {}", e))?;
        if config.get_connect_timeout().is_none() {
            config.connect_timeout(CONNECT_TIMEOUT);
        }
        let set_statement_timeout = !config
            .get_options()
            .is_some_and(|o| o.contains("statement_timeout"));
        if config.get_tcp_user_timeout().is_none() {
            config.tcp_user_timeout(QUERY_TIMEOUT);
        }
        if config.get_keepalives_idle() == DRIVER_KEEPALIVES_IDLE
            && config.get_keepalives_interval().is_none()
            && config.get_keepalives_retries().is_none()
        {
            config
                .keepalives_idle(Duration::from_secs(15))
                .keepalives_interval(Duration::from_secs(5))
                .keepalives_retries(3);
        }
        config.ssl_mode(match tls.mode {
            PgSslMode::Disable => SslMode::Disable,
            PgSslMode::Prefer => SslMode::Prefer,
            _ => SslMode::Require,
        });
        let connector = match tls.mode {
            PgSslMode::Disable => None,
            _ => Some(MakeRustlsConnect::new(pg_client_config(&tls)?)),
        };
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("octopus-postgres")
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?,
        );
        let rt_connect = Arc::clone(&rt);
        let connect = Box::new(move || {
            rt_connect.block_on(open(
                config.clone(),
                connector.clone(),
                set_statement_timeout,
                limit,
            ))
        });
        let backend = PostgresBackend {
            pool: Pool::new(pool_size, connect),
            rt,
        };
        backend.pool.with(|_| Ok(()))?;
        Ok(Arc::new(backend))
    }

    fn bind(ty: &Type, v: &SqlValue) -> Box<dyn ToSql + Sync> {
        match *ty {
            Type::INT2 => Box::new(v.as_i64().map(|i| i as i16)),
            Type::INT4 => Box::new(v.as_i64().map(|i| i as i32)),
            Type::INT8 => Box::new(v.as_i64()),
            Type::FLOAT4 => Box::new(v.as_f64().map(|f| f as f32)),
            Type::FLOAT8 | Type::NUMERIC => Box::new(v.as_f64()),
            _ => Box::new(v.as_opt_string()),
        }
    }

    fn read(row: &Row, idx: usize) -> SqlValue {
        let ty = row.columns()[idx].type_();
        let v = match *ty {
            Type::INT2 => row
                .get::<_, Option<i16>>(idx)
                .map(|i| SqlValue::Int(i as i64)),
            Type::INT4 => row
                .get::<_, Option<i32>>(idx)
                .map(|i| SqlValue::Int(i as i64)),
            Type::INT8 => row.get::<_, Option<i64>>(idx).map(SqlValue::Int),
            Type::FLOAT4 => row
                .get::<_, Option<f32>>(idx)
                .map(|f| SqlValue::Float(f as f64)),
            Type::FLOAT8 => row.get::<_, Option<f64>>(idx).map(SqlValue::Float),
            _ => row
                .try_get::<_, Option<String>>(idx)
                .ok()
                .flatten()
                .map(SqlValue::Text),
        };
        v.unwrap_or(SqlValue::Null)
    }

    impl SqlBackend for PostgresBackend {
        fn exec_batch(&self, sql: &str) -> Result<(), String> {
            self.pool.with(|c| self.rt.block_on(c.batch(sql)))
        }

        fn transaction(&self, statements: &[SqlStatement]) -> Result<(), String> {
            self.pool.with(|c| {
                self.rt.block_on(async {
                    c.batch("BEGIN").await?;
                    for (sql, params) in statements {
                        if let Err(e) = c.run(sql, params).await {
                            // A connection that timed out is closed instead,
                            // which rolls the transaction back on the server.
                            if !c.timed_out {
                                let _ = c.batch("ROLLBACK").await;
                            }
                            return Err(e);
                        }
                    }
                    c.batch("COMMIT").await
                })
            })
        }

        fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>, String> {
            self.pool.with(|c| {
                self.rt.block_on(async {
                    let rows = c.run(sql, params).await?;
                    Ok(rows
                        .iter()
                        .map(|r| (0..r.len()).map(|i| read(r, i)).collect())
                        .collect())
                })
            })
        }
    }

    /// A server that logs in, answers `SET`, and then never answers
    /// `SELECT hang`: the client gives up after its limit, closes that
    /// socket, and the next call opens a new connection.
    #[cfg(test)]
    mod hung_server_tests {
        use super::*;
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::mpsc;
        use std::time::Instant;

        fn send(s: &mut TcpStream, kind: u8, body: &[u8]) {
            let mut msg = vec![kind];
            msg.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
            msg.extend_from_slice(body);
            s.write_all(&msg).unwrap();
        }

        /// One message: its type and body; `None` when the client closed.
        fn recv(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
            let mut head = [0u8; 5];
            s.read_exact(&mut head).ok()?;
            let len = i32::from_be_bytes(head[1..5].try_into().unwrap()) as usize;
            let mut body = vec![0u8; len - 4];
            s.read_exact(&mut body).ok()?;
            Some((head[0], body))
        }

        fn serve(mut s: TcpStream, closed: mpsc::Sender<()>) {
            // The startup message has no type byte.
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut rest = vec![0u8; i32::from_be_bytes(len) as usize - 4];
            s.read_exact(&mut rest).unwrap();
            send(&mut s, b'R', &0i32.to_be_bytes());
            send(&mut s, b'Z', b"I");
            while let Some((kind, body)) = recv(&mut s) {
                let sql = String::from_utf8_lossy(&body);
                if kind == b'X' {
                    return;
                }
                if kind == b'Q' && sql.contains("hang") {
                    continue;
                }
                let tag: &[u8] = if sql.contains("SET") {
                    b"SET\0"
                } else {
                    b"SELECT 0\0"
                };
                send(&mut s, b'C', tag);
                send(&mut s, b'Z', b"I");
            }
            let _ = closed.send(());
        }

        #[test]
        fn a_server_that_stops_answering_is_given_up_on() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let (closed_tx, closed) = mpsc::channel();
            std::thread::spawn(move || {
                for s in listener.incoming() {
                    let tx = closed_tx.clone();
                    std::thread::spawn(move || serve(s.unwrap(), tx));
                }
            });
            let dsn = format!("postgres://u@127.0.0.1:{}/d?sslmode=disable", port);
            let db = connect_with(&dsn, 1, Duration::from_millis(300)).unwrap();

            let started = Instant::now();
            let err = db.exec_batch("SELECT hang").unwrap_err();
            assert!(err.contains("didn't answer within 300ms"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(3));
            closed
                .recv_timeout(Duration::from_secs(3))
                .expect("the hung connection's socket is closed");

            db.exec_batch("SELECT 1").unwrap();
        }
    }
}

#[cfg(not(feature = "postgres"))]
mod postgres_backend {
    use super::*;
    pub fn connect(_dsn: &str, _pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
        Err("the Postgres driver is not compiled in (enable the `postgres` feature)".to_string())
    }
}

// ============================================================================
// MySQL / MariaDB (mysql crate, which pools connections itself)
// ============================================================================

#[cfg(feature = "mysql")]
mod mysql_backend {
    use super::super::db_tls::{split_mysql_tls, MySqlSslMode, MySqlTls};
    use super::*;
    use mysql::prelude::Queryable;
    use mysql::{
        ClientIdentity, Opts, OptsBuilder, PoolConstraints, PoolOpts, SslOpts, TxOpts, Value,
    };

    struct MySqlBackend {
        pool: mysql::Pool,
    }

    /// Accepts "mysql://user:pass@host:port/db" and the Go driver form
    /// "user:pass@tcp(host:port)/db?parseTime=true".
    pub fn normalize_dsn(raw: &str) -> String {
        let raw = raw.trim();
        let url = if raw.starts_with("mysql://") || raw.starts_with("mariadb://") {
            raw.replacen("mariadb://", "mysql://", 1)
        } else if let Some((user, rest)) = raw.split_once("@tcp(") {
            match rest.split_once(')') {
                Some((host, tail)) => format!("mysql://{}@{}{}", user, host, tail),
                None => format!("mysql://{}", raw),
            }
        } else {
            format!("mysql://{}", raw)
        };
        // Drop options the Rust driver doesn't understand (e.g. parseTime).
        match url.split_once('?') {
            Some((base, query)) => {
                let kept: Vec<&str> = query
                    .split('&')
                    .filter(|kv| {
                        let key = kv.split('=').next().unwrap_or("");
                        !matches!(key, "parseTime" | "charset" | "loc" | "timeout")
                    })
                    .collect();
                if kept.is_empty() {
                    base.to_string()
                } else {
                    format!("{}?{}", base, kept.join("&"))
                }
            }
            None => url,
        }
    }

    /// TLS as the mysql client's `ssl-mode` says (see `db_tls`).
    pub fn connect(dsn: &str, pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
        let (url, tls) = split_mysql_tls(&normalize_dsn(dsn))?;
        let opts = Opts::from_url(&url).map_err(|e| format!("invalid DSN: {}", e))?;
        let constraints = PoolConstraints::new(0, pool_size).unwrap_or_default();
        // Read/write timeouts bound the handshake and every later query, so a
        // stalled server fails a call instead of hanging it.
        let builder = OptsBuilder::from_opts(opts)
            .tcp_connect_timeout(Some(CONNECT_TIMEOUT))
            .read_timeout(Some(QUERY_TIMEOUT))
            .write_timeout(Some(QUERY_TIMEOUT))
            .pool_opts(PoolOpts::default().with_constraints(constraints))
            .ssl_opts(ssl_opts(&tls));
        let pool = within(CONNECT_TIMEOUT, move || {
            let pool = mysql::Pool::new(builder).map_err(|e| e.to_string())?;
            // get_conn() keeps retrying a failing server; try_get_conn gives up.
            pool.try_get_conn(CONNECT_TIMEOUT)
                .map_err(|e| e.to_string())?;
            Ok(pool)
        })?;
        Ok(Arc::new(MySqlBackend { pool }))
    }

    fn ssl_opts(tls: &MySqlTls) -> Option<SslOpts> {
        if tls.mode == MySqlSslMode::Disabled {
            return None;
        }
        let mut opts = SslOpts::default()
            .with_danger_accept_invalid_certs(tls.mode == MySqlSslMode::Required)
            .with_danger_skip_domain_validation(tls.mode != MySqlSslMode::VerifyIdentity);
        if let Some(ca) = &tls.ca {
            opts = opts.with_root_cert_path(Some(std::path::PathBuf::from(ca)));
        }
        if let (Some(cert), Some(key)) = (&tls.cert, &tls.key) {
            opts = opts.with_client_identity(Some(ClientIdentity::new(
                std::path::PathBuf::from(cert),
                std::path::PathBuf::from(key),
            )));
        }
        Some(opts)
    }

    fn to_mysql(v: &SqlValue) -> Value {
        match v {
            SqlValue::Null => Value::NULL,
            SqlValue::Int(i) => Value::Int(*i),
            SqlValue::Float(f) => Value::Double(*f),
            SqlValue::Text(s) => Value::Bytes(s.as_bytes().to_vec()),
        }
    }

    fn from_mysql(v: Value) -> SqlValue {
        match v {
            Value::NULL => SqlValue::Null,
            Value::Int(i) => SqlValue::Int(i),
            Value::UInt(u) => SqlValue::Int(u as i64),
            Value::Float(f) => SqlValue::Float(f as f64),
            Value::Double(f) => SqlValue::Float(f),
            Value::Bytes(b) => SqlValue::Text(String::from_utf8_lossy(&b).into_owned()),
            other => SqlValue::Text(other.as_sql(true).trim_matches('\'').to_string()),
        }
    }

    fn params(values: &[SqlValue]) -> mysql::Params {
        if values.is_empty() {
            mysql::Params::Empty
        } else {
            mysql::Params::Positional(values.iter().map(to_mysql).collect())
        }
    }

    impl SqlBackend for MySqlBackend {
        fn exec_batch(&self, sql: &str) -> Result<(), String> {
            let mut conn = self.pool.get_conn().map_err(|e| e.to_string())?;
            for stmt in split_statements(sql) {
                conn.query_drop(stmt).map_err(|e| e.to_string())?;
            }
            Ok(())
        }

        fn transaction(&self, statements: &[SqlStatement]) -> Result<(), String> {
            let mut conn = self.pool.get_conn().map_err(|e| e.to_string())?;
            let mut tx = conn
                .start_transaction(TxOpts::default())
                .map_err(|e| e.to_string())?;
            for (sql, values) in statements {
                tx.exec_drop(sql.as_str(), params(values))
                    .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        }

        fn query(&self, sql: &str, values: &[SqlValue]) -> Result<Vec<SqlRow>, String> {
            let mut conn = self.pool.get_conn().map_err(|e| e.to_string())?;
            let rows: Vec<mysql::Row> =
                conn.exec(sql, params(values)).map_err(|e| e.to_string())?;
            Ok(rows
                .into_iter()
                .map(|r| r.unwrap().into_iter().map(from_mysql).collect())
                .collect())
        }
    }
}

#[cfg(not(feature = "mysql"))]
mod mysql_backend {
    use super::*;
    pub fn connect(_dsn: &str, _pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
        Err("the MySQL driver is not compiled in (enable the `mysql` feature)".to_string())
    }
}

// ============================================================================
// SQLite (rusqlite, bundled)
// ============================================================================

#[cfg(feature = "sqlite")]
mod sqlite_backend {
    use super::*;
    use rusqlite::types::{Value, ValueRef};
    use rusqlite::Connection;
    use std::collections::BTreeMap;

    struct SqliteBackend {
        path: String,
        /// None once closed (D41); the next call opens the file again.
        conn: Mutex<Option<Open>>,
    }

    struct Open {
        conn: Connection,
        /// The file, as `open_sqlite_files` lists it; None in memory.
        file: Option<String>,
    }

    /// The files this process's backends have open, with how many have
    /// each (tutorial's 30: a host's own SQLite must not open them).
    static OPEN: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

    /// `path` as the OS resolves it (symlinks, `..`), without Windows'
    /// `\\?\` prefix, so a host can compare it with its own resolved path.
    fn resolved(path: &str) -> Option<String> {
        let p = std::fs::canonicalize(path).ok()?;
        let s = p.to_string_lossy().into_owned();
        Some(match s.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
            _ => s,
        })
    }

    pub fn open_files() -> Vec<String> {
        OPEN.lock().unwrap().keys().cloned().collect()
    }

    impl Drop for Open {
        fn drop(&mut self) {
            if let Some(file) = &self.file {
                let mut open = OPEN.lock().unwrap();
                if let Some(n) = open.get_mut(file) {
                    *n -= 1;
                    if *n == 0 {
                        open.remove(file);
                    }
                }
            }
        }
    }

    fn open(path: &str) -> Result<Open, String> {
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        // WAL lets readers proceed while a job is being written.
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        let _ = conn.pragma_update(None, "foreign_keys", "ON");
        let file = resolved(path);
        if let Some(f) = &file {
            *OPEN.lock().unwrap().entry(f.clone()).or_insert(0) += 1;
        }
        Ok(Open { conn, file })
    }

    impl SqliteBackend {
        /// The connection, opened again if the backend was closed.
        fn conn(&self) -> Result<std::sync::MutexGuard<'_, Option<Open>>, String> {
            let mut guard = self.conn.lock().unwrap();
            if guard.is_none() {
                *guard = Some(open(&self.path)?);
            }
            Ok(guard)
        }
    }

    /// Accepts a plain path, "sqlite://path" or "file:path".
    pub fn normalize_path(dsn: &str) -> String {
        let d = dsn.trim();
        let d = d
            .strip_prefix("sqlite3://")
            .or_else(|| d.strip_prefix("sqlite://"))
            .unwrap_or(d);
        d.split('?').next().unwrap_or(d).to_string()
    }

    pub fn connect(dsn: &str) -> Result<Arc<dyn SqlBackend>, String> {
        let path = normalize_path(dsn);
        if let Some(parent) = std::path::Path::new(&path).parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let first = open(&path)?;
        Ok(Arc::new(SqliteBackend {
            path,
            conn: Mutex::new(Some(first)),
        }))
    }

    fn to_sqlite(v: &SqlValue) -> Value {
        match v {
            SqlValue::Null => Value::Null,
            SqlValue::Int(i) => Value::Integer(*i),
            SqlValue::Float(f) => Value::Real(*f),
            SqlValue::Text(s) => Value::Text(s.clone()),
        }
    }

    fn from_sqlite(v: ValueRef<'_>) -> SqlValue {
        match v {
            ValueRef::Null => SqlValue::Null,
            ValueRef::Integer(i) => SqlValue::Int(i),
            ValueRef::Real(f) => SqlValue::Float(f),
            ValueRef::Text(t) | ValueRef::Blob(t) => {
                SqlValue::Text(String::from_utf8_lossy(t).into_owned())
            }
        }
    }

    impl SqlBackend for SqliteBackend {
        fn exec_batch(&self, sql: &str) -> Result<(), String> {
            let guard = self.conn()?;
            let conn = &guard.as_ref().unwrap().conn;
            conn.execute_batch(sql).map_err(|e| e.to_string())
        }

        fn transaction(&self, statements: &[SqlStatement]) -> Result<(), String> {
            let mut guard = self.conn()?;
            let conn = &mut guard.as_mut().unwrap().conn;
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for (sql, values) in statements {
                let mut st = tx.prepare_cached(sql).map_err(|e| e.to_string())?;
                let params: Vec<Value> = values.iter().map(to_sqlite).collect();
                st.execute(rusqlite::params_from_iter(params))
                    .map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        }

        fn query(&self, sql: &str, values: &[SqlValue]) -> Result<Vec<SqlRow>, String> {
            let guard = self.conn()?;
            let conn = &guard.as_ref().unwrap().conn;
            let mut st = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
            let cols = st.column_count();
            let params: Vec<Value> = values.iter().map(to_sqlite).collect();
            let mut rows = st
                .query(rusqlite::params_from_iter(params))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let mut r = Vec::with_capacity(cols);
                for i in 0..cols {
                    r.push(from_sqlite(row.get_ref(i).map_err(|e| e.to_string())?));
                }
                out.push(r);
            }
            Ok(out)
        }

        fn close(&self) {
            let mut guard = self.conn.lock().unwrap();
            // An in-memory database is its connection: closing it would
            // lose the jobs.
            if guard.as_ref().is_some_and(|o| o.file.is_some()) {
                guard.take();
            }
        }
    }
}

#[cfg(not(feature = "sqlite"))]
mod sqlite_backend {
    use super::*;
    pub fn connect(_dsn: &str) -> Result<Arc<dyn SqlBackend>, String> {
        Err("the SQLite driver is not compiled in (enable the `sqlite` feature)".to_string())
    }
    pub fn open_files() -> Vec<String> {
        Vec::new()
    }
}

/// The SQLite files the core's stores have open in this process, resolved
/// (symlinks followed). The core writes them with the SQLite compiled into
/// it: a second copy of SQLite in the same process (Python's `sqlite3`,
/// .NET's `Microsoft.Data.Sqlite`) doesn't see its locks, and opening one of
/// these files with it can crash the process (bus error) or corrupt the
/// file. Hosts check a path against this list (the tutorial's 30, D40).
pub fn open_sqlite_files() -> Vec<String> {
    sqlite_backend::open_files()
}

// ============================================================================
// SQL Server (tiberius on a private tokio runtime)
// ============================================================================

#[cfg(feature = "mssql")]
mod mssql_backend {
    use super::*;
    use std::future::Future;
    use tiberius::{AuthMethod, Client, ColumnData, Config, Query, Row};
    use tokio::net::TcpStream;
    use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

    type Conn = Client<Compat<TcpStream>>;

    /// How long one round trip may take before the client gives up on the
    /// connection: the server's `LOCK_TIMEOUT` and a margin, so that the
    /// server's own error, which keeps the session usable, comes first.
    const CLIENT_TIMEOUT: Duration = Duration::from_secs(QUERY_TIMEOUT.as_secs() + 5);

    struct MsSqlBackend {
        pool: Pool<Conn>,
        rt: Arc<tokio::runtime::Runtime>,
        /// How long a round trip may take (`CLIENT_TIMEOUT`).
        limit: Duration,
    }

    enum Fail {
        Db(String),
        Timeout(Duration),
    }

    impl From<Fail> for String {
        fn from(f: Fail) -> String {
            match f {
                Fail::Db(msg) => msg,
                Fail::Timeout(limit) => {
                    format!("the SQL Server didn't answer within {:?}", limit)
                }
            }
        }
    }

    /// One round trip, or `Fail::Timeout` after `limit`. A connection that
    /// timed out is left in the middle of a reply and must not be used again;
    /// the pool drops a connection whose call failed, and dropping it closes
    /// the socket, which ends the session on the server.
    async fn bounded<T>(
        limit: Duration,
        round_trip: impl Future<Output = tiberius::Result<T>>,
    ) -> Result<T, Fail> {
        match tokio::time::timeout(limit, round_trip).await {
            Ok(res) => res.map_err(|e| Fail::Db(e.to_string())),
            Err(_) => Err(Fail::Timeout(limit)),
        }
    }

    async fn batch(c: &mut Conn, sql: &str) -> tiberius::Result<()> {
        c.simple_query(sql).await?.into_results().await.map(|_| ())
    }

    async fn execute(c: &mut Conn, sql: &str, params: &[SqlValue]) -> tiberius::Result<()> {
        build(sql, params).execute(c).await.map(|_| ())
    }

    async fn rows(c: &mut Conn, sql: &str, params: &[SqlValue]) -> tiberius::Result<Vec<Row>> {
        build(sql, params).query(c).await?.into_first_result().await
    }

    /// Builds a tiberius config from an ADO string
    /// ("Server=host,1433;Database=db;User Id=sa;Password=...") or a URL
    /// ("sqlserver://user:pass@host:1433?database=db").
    pub fn parse_config(dsn: &str) -> Result<Config, String> {
        let d = dsn.trim();
        let url = d
            .strip_prefix("sqlserver://")
            .or_else(|| d.strip_prefix("mssql://"));
        let Some(rest) = url else {
            return Config::from_ado_string(d).map_err(|e| e.to_string());
        };
        let (auth_host, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (auth, host) = match auth_host.rsplit_once('@') {
            Some((a, h)) => (Some(a), h),
            None => (None, auth_host),
        };
        let host = host.trim_end_matches('/');
        let (h, port) = match host.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().unwrap_or(1433)),
            None => (host, 1433),
        };
        let mut cfg = Config::new();
        cfg.host(h);
        cfg.port(port);
        if let Some(a) = auth {
            let (u, p) = a.split_once(':').unwrap_or((a, ""));
            cfg.authentication(AuthMethod::sql_server(
                crate::url::url_decode(u),
                crate::url::url_decode(p),
            ));
        }
        let mut trust = true;
        for kv in query.split('&').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            match k.to_ascii_lowercase().as_str() {
                "database" => cfg.database(crate::url::url_decode(v)),
                "trustservercertificate" => trust = !v.eq_ignore_ascii_case("false"),
                "encrypt" if v.eq_ignore_ascii_case("disable") => {
                    cfg.encryption(tiberius::EncryptionLevel::NotSupported)
                }
                _ => {}
            }
        }
        if trust {
            cfg.trust_cert();
        }
        Ok(cfg)
    }

    /// Connects, logs in and sets the session's `LOCK_TIMEOUT`, all within
    /// `CONNECT_TIMEOUT`: a server that accepts TCP and then stalls must not
    /// hang the caller.
    async fn open(cfg: Config) -> Result<Conn, String> {
        let connect = async {
            let tcp = TcpStream::connect(cfg.get_addr())
                .await
                .map_err(|e| e.to_string())?;
            tcp.set_nodelay(true).map_err(|e| e.to_string())?;
            let mut client = Client::connect(cfg, tcp.compat_write())
                .await
                .map_err(|e| e.to_string())?;
            let set = format!("SET LOCK_TIMEOUT {}", QUERY_TIMEOUT.as_millis());
            batch(&mut client, &set).await.map_err(|e| e.to_string())?;
            Ok(client)
        };
        tokio::time::timeout(CONNECT_TIMEOUT, connect)
            .await
            .map_err(|_| format!("connect timeout after {:?}", CONNECT_TIMEOUT))?
    }

    /// Opens the SQL Server store's connections. SQL Server has no session
    /// limit on a statement's time, so:
    /// - each new connection runs `SET LOCK_TIMEOUT` to `QUERY_TIMEOUT`: a
    ///   statement that waits that long for a lock fails (error 1222) and
    ///   the session stays usable;
    /// - the client gives up on any round trip after `CLIENT_TIMEOUT` and
    ///   closes that connection, which also covers a server that stops
    ///   answering. The server ends the session when it sees the socket
    ///   close; a statement already running may finish first.
    pub fn connect(dsn: &str, pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
        connect_with(dsn, pool_size, CLIENT_TIMEOUT)
    }

    fn connect_with(
        dsn: &str,
        pool_size: usize,
        limit: Duration,
    ) -> Result<Arc<dyn SqlBackend>, String> {
        let cfg = parse_config(dsn)?;
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("octopus-mssql")
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?,
        );
        let rt_connect = Arc::clone(&rt);
        let connect = Box::new(move || rt_connect.block_on(open(cfg.clone())));
        let backend = MsSqlBackend {
            pool: Pool::new(pool_size, connect),
            rt,
            limit,
        };
        backend.pool.with(|_| Ok(()))?;
        Ok(Arc::new(backend))
    }

    fn build<'a>(sql: &str, params: &'a [SqlValue]) -> Query<'a> {
        let mut q = Query::new(number_placeholders(sql, "@P"));
        for p in params {
            match p {
                SqlValue::Null => q.bind(Option::<String>::None),
                SqlValue::Int(i) => q.bind(*i),
                SqlValue::Float(f) => q.bind(*f),
                SqlValue::Text(s) => q.bind(s.as_str()),
            }
        }
        q
    }

    fn from_column(col: ColumnData<'_>) -> SqlValue {
        match col {
            ColumnData::U8(v) => v.map(|i| SqlValue::Int(i as i64)),
            ColumnData::I16(v) => v.map(|i| SqlValue::Int(i as i64)),
            ColumnData::I32(v) => v.map(|i| SqlValue::Int(i as i64)),
            ColumnData::I64(v) => v.map(SqlValue::Int),
            ColumnData::F32(v) => v.map(|f| SqlValue::Float(f as f64)),
            ColumnData::F64(v) => v.map(SqlValue::Float),
            ColumnData::Bit(v) => v.map(|b| SqlValue::Int(b as i64)),
            ColumnData::String(v) => v.map(|s| SqlValue::Text(s.into_owned())),
            _ => None,
        }
        .unwrap_or(SqlValue::Null)
    }

    impl SqlBackend for MsSqlBackend {
        fn exec_batch(&self, sql: &str) -> Result<(), String> {
            self.pool.with(|c| {
                self.rt
                    .block_on(bounded(self.limit, batch(c, sql)))
                    .map_err(String::from)
            })
        }

        fn transaction(&self, statements: &[SqlStatement]) -> Result<(), String> {
            let limit = self.limit;
            self.pool.with(|c| {
                self.rt
                    .block_on(async {
                        bounded(limit, batch(c, "BEGIN TRANSACTION")).await?;
                        for (sql, params) in statements {
                            match bounded(limit, execute(c, sql, params)).await {
                                Ok(()) => {}
                                // A connection that timed out is closed instead,
                                // which rolls the transaction back on the server.
                                Err(f @ Fail::Timeout(_)) => return Err(f),
                                Err(f) => {
                                    let _ = bounded(limit, batch(c, "ROLLBACK TRANSACTION")).await;
                                    return Err(f);
                                }
                            }
                        }
                        bounded(limit, batch(c, "COMMIT TRANSACTION")).await
                    })
                    .map_err(String::from)
            })
        }

        fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>, String> {
            self.pool.with(|c| {
                let rows = self
                    .rt
                    .block_on(bounded(self.limit, rows(c, sql, params)))
                    .map_err(String::from)?;
                Ok(rows
                    .into_iter()
                    .map(|r| r.into_iter().map(from_column).collect())
                    .collect())
            })
        }
    }

    /// Needs a live server: set `OCTOPUS_TEST_SQLSERVER_DSN` (see
    /// `rust/tests/state_store_integration_test.rs`).
    #[cfg(test)]
    mod live_tests {
        use super::*;
        use std::time::Instant;

        #[test]
        fn a_round_trip_past_the_limit_is_given_up_on() {
            let Some(dsn) = std::env::var("OCTOPUS_TEST_SQLSERVER_DSN")
                .ok()
                .filter(|v| !v.is_empty())
            else {
                return;
            };
            let db = connect_with(&dsn, 1, Duration::from_secs(1)).unwrap();
            let lock_timeout = || db.query("SELECT @@LOCK_TIMEOUT", &[]).unwrap()[0][0].as_i64();
            assert_eq!(lock_timeout(), Some(QUERY_TIMEOUT.as_millis() as i64));

            let started = Instant::now();
            let err = db.query("WAITFOR DELAY '00:00:03'", &[]).unwrap_err();
            assert!(err.contains("didn't answer within 1s"), "{err}");
            assert!(started.elapsed() < Duration::from_secs(2));

            // The timed-out connection was dropped; the next call opens a new one.
            assert_eq!(lock_timeout(), Some(QUERY_TIMEOUT.as_millis() as i64));

            // A transaction that times out isn't committed.
            let table = format!("octopus_timeout_{}", std::process::id());
            db.exec_batch(&format!("CREATE TABLE {table} (n INT)"))
                .unwrap();
            let err = db
                .transaction(&[
                    (
                        format!("INSERT INTO {table} (n) VALUES (?)"),
                        vec![SqlValue::Int(1)],
                    ),
                    ("WAITFOR DELAY '00:00:03'".to_string(), vec![]),
                ])
                .unwrap_err();
            assert!(err.contains("didn't answer"), "{err}");
            // The abandoned session holds its row lock until the server sees
            // the socket closed, after its WAITFOR.
            std::thread::sleep(Duration::from_secs(3));
            let count = db
                .query(&format!("SELECT COUNT(*) FROM {table}"), &[])
                .unwrap()[0][0]
                .as_i64();
            db.exec_batch(&format!("DROP TABLE {table}")).unwrap();
            assert_eq!(count, Some(0));
        }
    }
}

#[cfg(not(feature = "mssql"))]
mod mssql_backend {
    use super::*;
    pub fn connect(_dsn: &str, _pool_size: usize) -> Result<Arc<dyn SqlBackend>, String> {
        Err("the SQL Server driver is not compiled in (enable the `mssql` feature)".to_string())
    }
}

#[cfg(feature = "mssql")]
pub use mssql_backend::parse_config as parse_mssql_config;
#[cfg(feature = "mysql")]
pub use mysql_backend::normalize_dsn as normalize_mysql_dsn;
#[cfg(feature = "sqlite")]
pub use sqlite_backend::normalize_path as normalize_sqlite_path;
