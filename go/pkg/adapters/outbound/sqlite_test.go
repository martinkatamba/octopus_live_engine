package outbound

import (
	"context"
	"path/filepath"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// The path comes from the same keys, in the same order, as in the core.
func TestSqlitePathResolution(t *testing.T) {
	t.Setenv("SQLITE_PATH", "")
	cases := []struct {
		config map[string]interface{}
		want   string
	}{
		{map[string]interface{}{}, DefaultSqlitePath},
		{map[string]interface{}{"path": "a.sqlite", "sqlite_path": "b.sqlite"}, "a.sqlite"},
		{map[string]interface{}{"sqlite_path": "b.sqlite", "dsn": "c.sqlite"}, "b.sqlite"},
		{map[string]interface{}{"db_path": "d.sqlite", "dsn": "c.sqlite"}, "d.sqlite"},
		{map[string]interface{}{"dsn": "sqlite:///var/jobs.sqlite?mode=rwc"}, "/var/jobs.sqlite"},
		{map[string]interface{}{"url": "sqlite3://data/x.sqlite"}, "data/x.sqlite"},
		{map[string]interface{}{"path": "  "}, DefaultSqlitePath},
	}
	for _, c := range cases {
		if got := sqlitePath(c.config); got != c.want {
			t.Errorf("sqlitePath(%v) = %q, want %q", c.config, got, c.want)
		}
	}
	t.Setenv("SQLITE_PATH", "env.sqlite")
	if got := sqlitePath(map[string]interface{}{}); got != "env.sqlite" {
		t.Errorf("with SQLITE_PATH set: %q", got)
	}
}

// An exceptions entry's headers are kept with the job, so the answer a stored
// job gives sends them (the .NET tutorial's D26, where the core dropped them).
func TestAnEntrysHeadersAreKeptWithTheJob(t *testing.T) {
	path := filepath.Join(t.TempDir(), "jobs.sqlite")
	open := func() *RelationalStateStore {
		db, err := openSqlite(path)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = db.Close() })
		return NewRelationalStateStore(db, &SqliteDialect{})
	}
	ctx := context.Background()
	code := 404
	if err := open().SaveState(ctx, &models.ExecutionState{
		JobID: "job-404", WorkflowName: "shop", Status: models.StatusFailed, ErrorCode: &code,
		ErrorHeaders: map[string]string{"X-Shop-Hint": "see-the-catalog"},
	}); err != nil {
		t.Fatal(err)
	}
	// Another store on the file: what it reads is the database's.
	got, err := open().GetState(ctx, "job-404")
	if err != nil {
		t.Fatal(err)
	}
	if got.ErrorHeaders["X-Shop-Hint"] != "see-the-catalog" {
		t.Fatalf("headers = %v", got.ErrorHeaders)
	}
}
