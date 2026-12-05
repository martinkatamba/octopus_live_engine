package outbound

import (
	"context"
	"database/sql"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	// A pure-Go SQLite driver (no cgo), registered as "sqlite".
	_ "modernc.org/sqlite"
)

// DefaultSqlitePath is where `store: sqlite` writes when no path is
// configured, as in the core and the Python SDK.
const DefaultSqlitePath = "data/octopus_state.sqlite"

// sqlitePath resolves the database file the way the core does: `path`,
// `sqlite_path` or `db_path`; else `dsn`, `url`, `connection_string` or
// SQLITE_PATH; else DefaultSqlitePath.
func sqlitePath(config map[string]interface{}) string {
	for _, k := range []string{"path", "sqlite_path", "db_path", "dsn", "url", "connection_string"} {
		if v, ok := config[k].(string); ok && strings.TrimSpace(v) != "" {
			return normalizeSqlitePath(v)
		}
	}
	if v := os.Getenv("SQLITE_PATH"); v != "" {
		return normalizeSqlitePath(v)
	}
	return DefaultSqlitePath
}

// normalizeSqlitePath accepts a plain path, "sqlite://path" or
// "sqlite3://path", and drops any query string.
func normalizeSqlitePath(dsn string) string {
	d := strings.TrimSpace(dsn)
	for _, prefix := range []string{"sqlite3://", "sqlite://"} {
		if strings.HasPrefix(d, prefix) {
			d = strings.TrimPrefix(d, prefix)
			break
		}
	}
	if i := strings.IndexByte(d, '?'); i >= 0 {
		d = d[:i]
	}
	return d
}

// openSqlite opens (creating if need be) the database at path, with the
// core's settings: one connection, so writes don't collide; a 5 s busy
// timeout for other processes; WAL, so readers proceed during a write; and
// foreign keys on.
func openSqlite(path string) (*sql.DB, error) {
	if dir := filepath.Dir(path); dir != "" && dir != "." {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return nil, err
		}
	}
	q := url.Values{}
	for _, p := range []string{"busy_timeout(5000)", "journal_mode(WAL)", "synchronous(NORMAL)", "foreign_keys(ON)"} {
		q.Add("_pragma", p)
	}
	db, err := sql.Open("sqlite", "file:"+path+"?"+q.Encode())
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := db.PingContext(ctx); err != nil {
		db.Close()
		return nil, fmt.Errorf("opening %s: %w", path, err)
	}
	return db, nil
}
