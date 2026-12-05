package tests

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"testing"

	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// newSqliteEngine loads a blueprint whose persistence is `store: sqlite` at dbPath.
func newSqliteEngine(t *testing.T, dbPath string) *pkg.OctopusLiveEngine {
	t.Helper()
	dir := t.TempDir()
	bp := fmt.Sprintf("workflow_name: kept\nversion: \"1.0.0\"\npersistence:\n  store: sqlite\n  path: %q\nsteps:\n  - id: greet\n    activity: Greet\n    is_output: true\n", dbPath)
	if err := os.WriteFile(filepath.Join(dir, "kept.yaml"), []byte(bp), 0o644); err != nil {
		t.Fatal(err)
	}
	engine := pkg.NewOctopusLiveEngine("")
	engine.RegisterActivity("Greet", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		return map[string]interface{}{"greeting": fmt.Sprintf("hi %v", in["name"])}, nil
	})
	if err := engine.LoadBlueprintsFromDirectory(dir); err != nil {
		t.Fatal(err)
	}
	return engine
}

// `store: sqlite` writes jobs to the file, so another engine on it reads them back.
func TestSqliteStoreKeepsJobsAcrossEngines(t *testing.T) {
	dbPath := filepath.Join(t.TempDir(), "nested", "jobs.sqlite")
	ctx := context.Background()

	first := newSqliteEngine(t, dbPath)
	st, err := first.ExecuteSync(ctx, "kept", map[string]interface{}{"name": "ada", "job_id": "job-1"})
	if err != nil || st.Status != models.StatusCompleted {
		t.Fatalf("run: %v %+v", err, st)
	}
	if _, err := os.Stat(dbPath); err != nil {
		t.Fatalf("the database file wasn't created: %v", err)
	}

	second := newSqliteEngine(t, dbPath)
	got, err := second.GetExecutionState(ctx, "job-1")
	if err != nil || got == nil {
		t.Fatalf("job-1 not found by a second engine: %v", err)
	}
	if got.Status != models.StatusCompleted || got.WorkflowName != "kept" {
		t.Fatalf("job-1 read back as %+v", got)
	}
	if len(got.Traces) != 1 || got.Traces[0].StepID != "greet" {
		t.Fatalf("job-1's traces read back as %+v", got.Traces)
	}
	if got.Data["greeting"] != "hi ada" {
		t.Fatalf("job-1's data read back as %v", got.Data)
	}
	list, err := second.ListExecutionStates(ctx, "kept", 10)
	if err != nil || len(list) != 1 {
		t.Fatalf("list: %v, %d jobs", err, len(list))
	}
}

// Runs saving at once don't collide: the store uses one connection.
func TestSqliteStoreSavesConcurrentRuns(t *testing.T) {
	engine := newSqliteEngine(t, filepath.Join(t.TempDir(), "jobs.sqlite"))
	ctx := context.Background()
	const n = 25
	var wg sync.WaitGroup
	errs := make(chan error, n)
	for i := 0; i < n; i++ {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			st, err := engine.ExecuteSync(ctx, "kept", map[string]interface{}{"name": i, "job_id": fmt.Sprintf("job-%d", i)})
			if err != nil || st.Status != models.StatusCompleted {
				errs <- fmt.Errorf("run %d: %v", i, err)
			}
		}(i)
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Error(err)
	}
	list, err := engine.ListExecutionStates(ctx, "kept", 100)
	if err != nil || len(list) != n {
		t.Fatalf("list: %v, %d jobs, want %d", err, len(list), n)
	}
}

// A database that can't be opened keeps jobs in memory, as the other stores do.
func TestSqliteStoreThatCantOpenKeepsJobsInMemory(t *testing.T) {
	blocker := filepath.Join(t.TempDir(), "a-file")
	if err := os.WriteFile(blocker, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	engine := newSqliteEngine(t, filepath.Join(blocker, "jobs.sqlite"))
	ctx := context.Background()
	st, err := engine.ExecuteSync(ctx, "kept", map[string]interface{}{"name": "bo", "job_id": "job-mem"})
	if err != nil || st.Status != models.StatusCompleted {
		t.Fatalf("run: %v %+v", err, st)
	}
	if got, _ := engine.GetExecutionState(ctx, "job-mem"); got == nil {
		t.Fatal("job-mem not kept in memory")
	}
}
