package io.octopus.live;

import io.octopus.live.adapters.outbound.RelationalSqlStateStore;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.ExecutionStatus;
import io.octopus.live.domain.models.StepExecutionTrace;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.CsvSource;

import javax.sql.DataSource;
import java.net.URI;
import java.sql.Connection;
import java.sql.Statement;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import static org.junit.jupiter.api.Assertions.*;

/**
 * A database created before client_host, duration_ms, error_code,
 * error_type and status_code gets them when a store opens it. Each case runs only when its
 * connection variable is set, as in ../rust/tests/state_store_integration_test.rs:
 * <pre>
 *   OCTOPUS_TEST_POSTGRES_DSN=postgresql://postgres:postgrespassword@localhost:5432/postgres?sslmode=disable
 *   OCTOPUS_TEST_MYSQL_DSN=mysql://root:rootpassword@localhost:3306/mysql
 *   OCTOPUS_TEST_SQLSERVER_DSN="Server=localhost,1433;Database=master;User Id=sa;Password=StrongPassword123!;TrustServerCertificate=True"
 * </pre>
 * Each case creates a database of its own, and drops it at the end.
 */
class StoreMigrationTest {

    private static final Map<String, String[]> OLD_SCHEMA = Map.of(
        "postgres", new String[]{
            """
            CREATE TABLE execution_states (job_id VARCHAR(255) PRIMARY KEY, workflow_name VARCHAR(255) NOT NULL,
                status VARCHAR(64) NOT NULL, route VARCHAR(512), method VARCHAR(32), current_step_id VARCHAR(255),
                current_index INT, total_steps INT, data TEXT, output_data TEXT, error TEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))""",
            """
            CREATE TABLE step_traces (id BIGSERIAL PRIMARY KEY, job_id VARCHAR(255) NOT NULL,
                step_id VARCHAR(255) NOT NULL, activity_name VARCHAR(255), status VARCHAR(64) NOT NULL,
                input_payload TEXT, output_payload TEXT, error_message TEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))"""},
        "mysql", new String[]{
            """
            CREATE TABLE execution_states (job_id VARCHAR(255) PRIMARY KEY, workflow_name VARCHAR(255) NOT NULL,
                status VARCHAR(64) NOT NULL, route VARCHAR(512), method VARCHAR(32), current_step_id VARCHAR(255),
                current_index INT, total_steps INT, data LONGTEXT, output_data LONGTEXT, error LONGTEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))""",
            """
            CREATE TABLE step_traces (id BIGINT AUTO_INCREMENT PRIMARY KEY, job_id VARCHAR(255) NOT NULL,
                step_id VARCHAR(255) NOT NULL, activity_name VARCHAR(255), status VARCHAR(64) NOT NULL,
                input_payload LONGTEXT, output_payload LONGTEXT, error_message LONGTEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))"""},
        "sqlserver", new String[]{
            """
            CREATE TABLE execution_states (job_id NVARCHAR(255) PRIMARY KEY, workflow_name NVARCHAR(255) NOT NULL,
                status NVARCHAR(64) NOT NULL, route NVARCHAR(512), method NVARCHAR(32), current_step_id NVARCHAR(255),
                current_index INT, total_steps INT, data NVARCHAR(MAX), output_data NVARCHAR(MAX), error NVARCHAR(MAX),
                started_at NVARCHAR(64), finished_at NVARCHAR(64))""",
            """
            CREATE TABLE step_traces (id BIGINT IDENTITY(1,1) PRIMARY KEY, job_id NVARCHAR(255) NOT NULL,
                step_id NVARCHAR(255) NOT NULL, activity_name NVARCHAR(255), status NVARCHAR(64) NOT NULL,
                input_payload NVARCHAR(MAX), output_payload NVARCHAR(MAX), error_message NVARCHAR(MAX),
                started_at NVARCHAR(64), finished_at NVARCHAR(64))"""});

    private static RelationalSqlStateStore.ISqlDialect dialect(String name) {
        return switch (name) {
            case "postgres" -> new RelationalSqlStateStore.PostgresDialect();
            case "mysql" -> new RelationalSqlStateStore.MySqlDialect();
            default -> new RelationalSqlStateStore.SqlServerDialect();
        };
    }

    /** The test DSN as a DataSource on database {@code db} (the DSN's own database when null). */
    private static DataSource dataSource(String name, String dsn, String db) throws Exception {
        if (name.equals("sqlserver")) {
            // An ADO string ("Server=host,port;Database=...;User Id=...;Password=..."),
            // which the store's createDataSource doesn't read.
            Map<String, String> kv = new HashMap<>();
            for (String part : dsn.split(";")) {
                String[] p = part.split("=", 2);
                if (p.length == 2) kv.put(p[0].trim().toLowerCase(), p[1].trim());
            }
            String[] server = kv.getOrDefault("server", "localhost").split(",");
            var ds = new com.microsoft.sqlserver.jdbc.SQLServerDataSource();
            ds.setServerName(server[0]);
            if (server.length > 1) ds.setPortNumber(Integer.parseInt(server[1]));
            ds.setDatabaseName(db != null ? db : kv.getOrDefault("database", "master"));
            ds.setUser(kv.get("user id"));
            ds.setPassword(kv.get("password"));
            ds.setTrustServerCertificate(true);
            ds.setEncrypt(false);
            return ds;
        }
        if (db != null) {
            URI u = new URI(dsn);
            dsn = new URI(u.getScheme(), u.getUserInfo(), u.getHost(), u.getPort(), "/" + db, u.getQuery(), null).toString();
        }
        return RelationalSqlStateStore.createDataSource(dialect(name), dsn);
    }

    private static void exec(DataSource ds, String sql) throws Exception {
        try (Connection c = ds.getConnection(); Statement st = c.createStatement()) {
            st.execute(sql);
        }
    }

    @ParameterizedTest
    @CsvSource({
        "postgres, OCTOPUS_TEST_POSTGRES_DSN",
        "mysql, OCTOPUS_TEST_MYSQL_DSN",
        "sqlserver, OCTOPUS_TEST_SQLSERVER_DSN",
    })
    void anOldDatabaseGetsTheAddedColumns(String name, String env) throws Exception {
        String dsn = System.getenv(env);
        if (dsn == null || dsn.isEmpty()) return;

        String db = "octopus_migrate_" + System.nanoTime();
        DataSource admin = dataSource(name, dsn, null);
        exec(admin, "CREATE DATABASE " + db);
        try {
            DataSource ds = dataSource(name, dsn, db);
            for (String ddl : OLD_SCHEMA.get(name)) exec(ds, ddl);

            ExecutionState job = new ExecutionState();
            job.setJobId("job_old_schema");
            job.setWorkflowName("wf");
            job.setStatus(ExecutionStatus.FAILED);
            job.setData(new HashMap<>(Map.of("n", 1)));
            job.setStartedAt("2026-11-30T10:00:00Z");
            job.setClientHost("10.0.0.7");
            job.setDurationMs(12.5);
            job.setErrorCode(502);
            job.setErrorType("UpstreamError");
            job.setStatusCode(502);
            StepExecutionTrace trace = new StepExecutionTrace();
            trace.setStepId("s1");
            trace.setActivityName("A");
            trace.setStatus("FAILED");
            trace.setDurationMs(3.5);
            job.setTraces(new java.util.ArrayList<>(List.of(trace)));
            new RelationalSqlStateStore(dialect(name), ds).saveState(job);

            // A second store, with no cache, reads the row back from the database.
            RelationalSqlStateStore again = new RelationalSqlStateStore(dialect(name), ds);
            ExecutionState got = again.getState("job_old_schema");
            assertNotNull(got);
            assertEquals("10.0.0.7", got.getClientHost());
            assertEquals(Double.valueOf(12.5), got.getDurationMs());
            assertEquals(Integer.valueOf(502), got.getErrorCode());
            assertEquals("UpstreamError", got.getErrorType());
            assertEquals(Integer.valueOf(502), got.getStatusCode());
            assertEquals(1, got.getTraces().size());
            assertEquals(3.5, got.getTraces().get(0).getDurationMs());

            List<ExecutionState> listed = again.listStates("wf", 10);
            assertEquals(1, listed.size());
            assertEquals("job_old_schema", listed.get(0).getJobId());
        } finally {
            if (name.equals("sqlserver")) exec(admin, "ALTER DATABASE " + db + " SET SINGLE_USER WITH ROLLBACK IMMEDIATE");
            exec(admin, name.equals("postgres") ? "DROP DATABASE " + db + " WITH (FORCE)" : "DROP DATABASE " + db);
        }
    }
}
