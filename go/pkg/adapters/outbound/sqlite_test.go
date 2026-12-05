package outbound

import "testing"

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
