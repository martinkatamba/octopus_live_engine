package outbound

// A database created before client_host, duration_ms, error_code and
// error_type gets them when a store opens it. Each case runs only when its
// connection variable is set, as in ../rust/tests/state_store_integration_test.rs:
//
//	OCTOPUS_TEST_POSTGRES_DSN=postgresql://postgres:postgrespassword@localhost:5432/postgres?sslmode=disable
//	OCTOPUS_TEST_MYSQL_DSN=mysql://root:rootpassword@localhost:3306/mysql
//	OCTOPUS_TEST_SQLSERVER_DSN="Server=localhost,1433;Database=master;User Id=sa;Password=StrongPassword123!;TrustServerCertificate=True"
//
// Each case creates a database of its own, and drops it at the end.

import (
	"context"
	"database/sql"
	"fmt"
	"net/url"
	"os"
	"regexp"
	"testing"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// oldSchema is each dialect's tables as they were before the added columns.
var oldSchema = map[string][]string{
	"postgres": {
		`CREATE TABLE execution_states (job_id VARCHAR(255) PRIMARY KEY, workflow_name VARCHAR(255) NOT NULL,
			status VARCHAR(64) NOT NULL, route VARCHAR(512), method VARCHAR(32), current_step_id VARCHAR(255),
			current_index INT, total_steps INT, data TEXT, output_data TEXT, error TEXT,
			started_at VARCHAR(64), finished_at VARCHAR(64))`,
		`CREATE TABLE step_traces (id BIGSERIAL PRIMARY KEY, job_id VARCHAR(255) NOT NULL,
			step_id VARCHAR(255) NOT NULL, activity_name VARCHAR(255), status VARCHAR(64) NOT NULL,
			input_payload TEXT, output_payload TEXT, error_message TEXT,
			started_at VARCHAR(64), finished_at VARCHAR(64))`,
	},
	"mysql": {
		`CREATE TABLE execution_states (job_id VARCHAR(255) PRIMARY KEY, workflow_name VARCHAR(255) NOT NULL,
			status VARCHAR(64) NOT NULL, route VARCHAR(512), method VARCHAR(32), current_step_id VARCHAR(255),
			current_index INT, total_steps INT, data LONGTEXT, output_data LONGTEXT, error LONGTEXT,
			started_at VARCHAR(64), finished_at VARCHAR(64))`,
		`CREATE TABLE step_traces (id BIGINT AUTO_INCREMENT PRIMARY KEY, job_id VARCHAR(255) NOT NULL,
			step_id VARCHAR(255) NOT NULL, activity_name VARCHAR(255), status VARCHAR(64) NOT NULL,
			input_payload LONGTEXT, output_payload LONGTEXT, error_message LONGTEXT,
			started_at VARCHAR(64), finished_at VARCHAR(64))`,
	},
	"sqlserver": {
		`CREATE TABLE execution_states (job_id NVARCHAR(255) PRIMARY KEY, workflow_name NVARCHAR(255) NOT NULL,
			status NVARCHAR(64) NOT NULL, route NVARCHAR(512), method NVARCHAR(32), current_step_id NVARCHAR(255),
			current_index INT, total_steps INT, data NVARCHAR(MAX), output_data NVARCHAR(MAX), error NVARCHAR(MAX),
			started_at NVARCHAR(64), finished_at NVARCHAR(64))`,
		`CREATE TABLE step_traces (id BIGINT IDENTITY(1,1) PRIMARY KEY, job_id NVARCHAR(255) NOT NULL,
			step_id NVARCHAR(255) NOT NULL, activity_name NVARCHAR(255), status NVARCHAR(64) NOT NULL,
			input_payload NVARCHAR(MAX), output_payload NVARCHAR(MAX), error_message NVARCHAR(MAX),
			started_at NVARCHAR(64), finished_at NVARCHAR(64))`,
	},
}

// liveDB is one database server under test.
type liveDB struct {
	dialect SQLDialect
	driver  string
	// open turns the test DSN, pointed at database db, into the driver's DSN.
	open func(dsn, db string) string
}

var liveDBs = map[string]liveDB{
	"OCTOPUS_TEST_POSTGRES_DSN": {&PostgresDialect{}, "postgres", func(dsn, db string) string {
		u, _ := url.Parse(dsn)
		u.Path = "/" + db
		return u.String()
	}},
	"OCTOPUS_TEST_MYSQL_DSN": {&MySqlDialect{}, "mysql", func(dsn, db string) string {
		u, _ := url.Parse(dsn)
		u.Path = "/" + db
		return normalizeMySqlDSN(u.String())
	}},
	"OCTOPUS_TEST_SQLSERVER_DSN": {&SqlServerDialect{}, "sqlserver", func(dsn, db string) string {
		return normalizeSqlServerDSN(regexp.MustCompile(`(?i)Database=[^;]*`).ReplaceAllString(dsn, "Database="+db))
	}},
}

func TestAnOldDatabaseGetsTheAddedColumns(t *testing.T) {
	for env, live := range liveDBs {
		dsn := os.Getenv(env)
		if dsn == "" {
			continue
		}
		t.Run(live.dialect.Name(), func(t *testing.T) {
			ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
			defer cancel()

			admin, err := sql.Open(live.driver, live.open(dsn, adminDB(live, dsn)))
			if err != nil {
				t.Fatal(err)
			}
			defer admin.Close()
			name := fmt.Sprintf("octopus_migrate_%d", time.Now().UnixNano())
			if _, err := admin.ExecContext(ctx, "CREATE DATABASE "+name); err != nil {
				t.Fatalf("creating the test database: %v", err)
			}
			defer func() {
				if live.driver == "sqlserver" {
					_, _ = admin.Exec("ALTER DATABASE " + name + " SET SINGLE_USER WITH ROLLBACK IMMEDIATE")
				}
				if _, err := admin.Exec("DROP DATABASE " + name); err != nil {
					t.Logf("dropping %s: %v", name, err)
				}
			}()

			db, err := sql.Open(live.driver, live.open(dsn, name))
			if err != nil {
				t.Fatal(err)
			}
			defer db.Close() // before the drop, which open connections block
			for _, ddl := range oldSchema[live.dialect.Name()] {
				if _, err := db.ExecContext(ctx, ddl); err != nil {
					t.Fatalf("old schema: %v", err)
				}
			}

			store := NewRelationalStateStore(db, live.dialect)
			code, errType := 502, "UpstreamError"
			job := &models.ExecutionState{
				JobID:        "job_old_schema",
				WorkflowName: "wf",
				Status:       models.StatusFailed,
				Data:         map[string]interface{}{"n": 1.0},
				StartedAt:    "2026-11-30T10:00:00Z",
				ClientHost:   "10.0.0.7",
				DurationMs:   12.5,
				ErrorCode:    &code,
				ErrorType:    &errType,
				StatusCode:   &code,
				Traces: []models.StepExecutionTrace{
					{StepID: "s1", ActivityName: "A", Status: "FAILED", DurationMs: 3.5},
				},
			}
			if err := store.SaveState(ctx, job); err != nil {
				t.Fatalf("save on an old database: %v", err)
			}

			// A second store, with no cache, reads the row back from the database.
			again, err := sql.Open(live.driver, live.open(dsn, name))
			if err != nil {
				t.Fatal(err)
			}
			defer again.Close()
			got, err := NewRelationalStateStore(again, live.dialect).GetState(ctx, job.JobID)
			if err != nil {
				t.Fatalf("read back: %v", err)
			}
			if got.ClientHost != "10.0.0.7" || got.DurationMs != 12.5 || got.ErrorType == nil || *got.ErrorType != "UpstreamError" ||
				got.ErrorCode == nil || *got.ErrorCode != 502 || got.StatusCode == nil || *got.StatusCode != 502 {
				t.Fatalf("added columns not stored: %+v", got)
			}
			if len(got.Traces) != 1 || got.Traces[0].DurationMs != 3.5 {
				t.Fatalf("trace duration not stored: %+v", got.Traces)
			}
			listed, err := NewRelationalStateStore(again, live.dialect).ListStates(ctx, "wf", 10)
			if err != nil || len(listed) != 1 || listed[0].JobID != job.JobID {
				t.Fatalf("list: %v %+v", err, listed)
			}
		})
	}
}

// adminDB is the database the test DSN names, where the test database is
// created and dropped.
func adminDB(live liveDB, dsn string) string {
	if live.driver == "sqlserver" {
		if m := regexp.MustCompile(`(?i)Database=([^;]*)`).FindStringSubmatch(dsn); m != nil {
			return m[1]
		}
		return "master"
	}
	u, _ := url.Parse(dsn)
	if len(u.Path) > 1 {
		return u.Path[1:]
	}
	return "postgres"
}
