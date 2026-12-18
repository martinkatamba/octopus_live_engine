using System.Data.Common;
using Octopus.LiveEngine.Adapters.Outbound;
using Octopus.LiveEngine.Domain.Models;
using Xunit;

namespace Octopus.LiveEngine.Tests;

/// <summary>
/// A database created before client_host, duration_ms, error_code,
/// error_type and status_code gets them when a store opens it. Each case runs only when its
/// connection variable is set, as in ../rust/tests/state_store_integration_test.rs:
///   OCTOPUS_TEST_POSTGRES_DSN=postgresql://postgres:postgrespassword@localhost:5432/postgres?sslmode=disable
///   OCTOPUS_TEST_MYSQL_DSN=mysql://root:rootpassword@localhost:3306/mysql
///   OCTOPUS_TEST_SQLSERVER_DSN="Server=localhost,1433;Database=master;User Id=sa;Password=StrongPassword123!;TrustServerCertificate=True"
/// Each case creates a database of its own, and drops it at the end.
/// </summary>
public class StoreMigrationTests
{
    private static readonly Dictionary<string, string[]> OldSchema = new()
    {
        ["postgres"] = new[]
        {
            """
            CREATE TABLE execution_states (job_id VARCHAR(255) PRIMARY KEY, workflow_name VARCHAR(255) NOT NULL,
                status VARCHAR(64) NOT NULL, route VARCHAR(512), method VARCHAR(32), current_step_id VARCHAR(255),
                current_index INT, total_steps INT, data TEXT, output_data TEXT, error TEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))
            """,
            """
            CREATE TABLE step_traces (id BIGSERIAL PRIMARY KEY, job_id VARCHAR(255) NOT NULL,
                step_id VARCHAR(255) NOT NULL, activity_name VARCHAR(255), status VARCHAR(64) NOT NULL,
                input_payload TEXT, output_payload TEXT, error_message TEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))
            """,
        },
        ["mysql"] = new[]
        {
            """
            CREATE TABLE execution_states (job_id VARCHAR(255) PRIMARY KEY, workflow_name VARCHAR(255) NOT NULL,
                status VARCHAR(64) NOT NULL, route VARCHAR(512), method VARCHAR(32), current_step_id VARCHAR(255),
                current_index INT, total_steps INT, data LONGTEXT, output_data LONGTEXT, error LONGTEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))
            """,
            """
            CREATE TABLE step_traces (id BIGINT AUTO_INCREMENT PRIMARY KEY, job_id VARCHAR(255) NOT NULL,
                step_id VARCHAR(255) NOT NULL, activity_name VARCHAR(255), status VARCHAR(64) NOT NULL,
                input_payload LONGTEXT, output_payload LONGTEXT, error_message LONGTEXT,
                started_at VARCHAR(64), finished_at VARCHAR(64))
            """,
        },
        ["sqlserver"] = new[]
        {
            """
            CREATE TABLE execution_states (job_id NVARCHAR(255) PRIMARY KEY, workflow_name NVARCHAR(255) NOT NULL,
                status NVARCHAR(64) NOT NULL, route NVARCHAR(512), method NVARCHAR(32), current_step_id NVARCHAR(255),
                current_index INT, total_steps INT, data NVARCHAR(MAX), output_data NVARCHAR(MAX), error NVARCHAR(MAX),
                started_at NVARCHAR(64), finished_at NVARCHAR(64))
            """,
            """
            CREATE TABLE step_traces (id BIGINT IDENTITY(1,1) PRIMARY KEY, job_id NVARCHAR(255) NOT NULL,
                step_id NVARCHAR(255) NOT NULL, activity_name NVARCHAR(255), status NVARCHAR(64) NOT NULL,
                input_payload NVARCHAR(MAX), output_payload NVARCHAR(MAX), error_message NVARCHAR(MAX),
                started_at NVARCHAR(64), finished_at NVARCHAR(64))
            """,
        },
    };

    /// <summary>The test DSN in the driver's own form, pointed at database <paramref name="db"/>
    /// (the DSN's own database when null).</summary>
    private static string ConnectionString(string dialect, string dsn, string? db) => dialect switch
    {
        "postgres" => new Npgsql.NpgsqlConnectionStringBuilder(RelationalSqlStateStore.NormalizePostgresConnectionString(dsn))
            { Database = db ?? new Npgsql.NpgsqlConnectionStringBuilder(RelationalSqlStateStore.NormalizePostgresConnectionString(dsn)).Database }
            .ConnectionString,
        "mysql" => db == null
            ? RelationalSqlStateStore.NormalizeMySqlConnectionString(dsn)
            : new MySqlConnector.MySqlConnectionStringBuilder(RelationalSqlStateStore.NormalizeMySqlConnectionString(dsn)) { Database = db }.ConnectionString,
        _ => db == null
            ? RelationalSqlStateStore.NormalizeSqlServerConnectionString(dsn)
            : new Microsoft.Data.SqlClient.SqlConnectionStringBuilder(RelationalSqlStateStore.NormalizeSqlServerConnectionString(dsn)) { InitialCatalog = db }.ConnectionString,
    };

    private static DbConnection Open(string dialect, string connectionString)
    {
        DbConnection conn = dialect switch
        {
            "postgres" => new Npgsql.NpgsqlConnection(connectionString),
            "mysql" => new MySqlConnector.MySqlConnection(connectionString),
            _ => new Microsoft.Data.SqlClient.SqlConnection(connectionString),
        };
        conn.Open();
        return conn;
    }

    private static void Exec(DbConnection conn, string sql)
    {
        using var cmd = conn.CreateCommand();
        cmd.CommandText = sql;
        cmd.ExecuteNonQuery();
    }

    [Theory]
    [InlineData("postgres", "OCTOPUS_TEST_POSTGRES_DSN")]
    [InlineData("mysql", "OCTOPUS_TEST_MYSQL_DSN")]
    [InlineData("sqlserver", "OCTOPUS_TEST_SQLSERVER_DSN")]
    public async Task AnOldDatabaseGetsTheAddedColumns(string dialect, string env)
    {
        var dsn = Environment.GetEnvironmentVariable(env);
        if (string.IsNullOrEmpty(dsn)) return;

        var name = $"octopus_migrate_{DateTime.UtcNow.Ticks}";
        using (var admin = Open(dialect, ConnectionString(dialect, dsn, null)))
        {
            Exec(admin, $"CREATE DATABASE {name}");
        }
        var cs = ConnectionString(dialect, dsn, name);
        try
        {
            using (var conn = Open(dialect, cs))
            {
                foreach (var ddl in OldSchema[dialect]) Exec(conn, ddl);
            }

            ISqlDialect sqlDialect = dialect switch
            {
                "postgres" => new PostgresDialect(),
                "mysql" => new MySqlDialect(),
                _ => new SqlServerDialect(),
            };
            var store = new RelationalSqlStateStore(sqlDialect, cs);
            await store.SaveStateAsync(new ExecutionState
            {
                JobId = "job_old_schema",
                WorkflowName = "wf",
                Status = ExecutionStatus.FAILED,
                Data = new() { ["n"] = 1 },
                StartedAt = "2026-11-30T10:00:00Z",
                ClientHost = "10.0.0.7",
                DurationMs = 12.5,
                ErrorCode = 502,
                ErrorType = "UpstreamError",
                StatusCode = 502,
                Traces = { new StepExecutionTrace { StepId = "s1", ActivityName = "A", Status = "FAILED", DurationMs = 3.5 } },
            });

            // A second store, with no cache, reads the row back from the database.
            var got = await new RelationalSqlStateStore(sqlDialect, cs).GetStateAsync("job_old_schema");
            Assert.NotNull(got);
            Assert.Equal("10.0.0.7", got!.ClientHost);
            Assert.Equal(12.5, got.DurationMs);
            Assert.Equal(502, got.ErrorCode);
            Assert.Equal("UpstreamError", got.ErrorType);
            Assert.Equal(502, got.StatusCode);
            Assert.Single(got.Traces);
            Assert.Equal(3.5, got.Traces[0].DurationMs);

            var listed = await new RelationalSqlStateStore(sqlDialect, cs).ListStatesAsync("wf", 10);
            Assert.Equal("job_old_schema", Assert.Single(listed).JobId);
        }
        finally
        {
            Npgsql.NpgsqlConnection.ClearAllPools();
            MySqlConnector.MySqlConnection.ClearAllPools();
            Microsoft.Data.SqlClient.SqlConnection.ClearAllPools();
            using var admin = Open(dialect, ConnectionString(dialect, dsn, null));
            if (dialect == "sqlserver") Exec(admin, $"ALTER DATABASE {name} SET SINGLE_USER WITH ROLLBACK IMMEDIATE");
            Exec(admin, dialect == "postgres" ? $"DROP DATABASE {name} WITH (FORCE)" : $"DROP DATABASE {name}");
        }
    }
}
