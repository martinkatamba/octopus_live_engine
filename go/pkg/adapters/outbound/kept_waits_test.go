package outbound

import (
	"context"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
)

// checkWaitStore: a kept wait is listed, taken once however many engines
// take it at once, and gone after (D38).
func checkWaitStore(t *testing.T, ws ports.IWaitStore) {
	t.Helper()
	ctx := context.Background()
	if err := ws.SaveWait(ctx, "job_a", "refunds", `{"job_id":"job_a","v":1}`); err != nil {
		t.Fatal(err)
	}
	if err := ws.SaveWait(ctx, "job_a", "refunds", `{"job_id":"job_a","v":2}`); err != nil {
		t.Fatal(err)
	}
	list, err := ws.ListWaits(ctx)
	if err != nil || len(list) != 1 || list[0] != `{"job_id":"job_a","v":2}` {
		t.Fatalf("list: %v %v", list, err)
	}
	var mu sync.Mutex
	got := 0
	var wg sync.WaitGroup
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if body, ok, err := ws.TakeWait(ctx, "job_a"); err == nil && ok && body != "" {
				mu.Lock()
				got++
				mu.Unlock()
			}
		}()
	}
	wg.Wait()
	if got != 1 {
		t.Fatalf("taken %d times", got)
	}
	if _, ok, err := ws.TakeWait(ctx, "job_a"); ok || err != nil {
		t.Fatalf("taken again: %v %v", ok, err)
	}
	if list, _ := ws.ListWaits(ctx); len(list) != 0 {
		t.Fatalf("still listed: %v", list)
	}
}

func TestSqliteKeepsWaits(t *testing.T) {
	db, err := openSqlite(filepath.Join(t.TempDir(), "jobs.sqlite"))
	if err != nil {
		t.Fatal(err)
	}
	store := NewRelationalStateStore(db, &SqliteDialect{})
	if !store.KeepsWaits() {
		t.Fatal("a store with a database keeps waits")
	}
	checkWaitStore(t, store)
	if NewRelationalStateStore(nil, &SqliteDialect{}).KeepsWaits() {
		t.Fatal("a store without a database keeps no waits")
	}
}

// Set OCTOPUS_TEST_REDIS_URL (a Redis you can write to) to run it.
func TestRedisKeepsWaits(t *testing.T) {
	url := os.Getenv("OCTOPUS_TEST_REDIS_URL")
	if url == "" {
		t.Skip("set OCTOPUS_TEST_REDIS_URL to run")
	}
	store, err := NewRedisStateStore(url, time.Minute, time.Minute, time.Minute, "octopus:test:"+newWaitToken())
	if err != nil {
		t.Fatal(err)
	}
	checkWaitStore(t, store)
}
