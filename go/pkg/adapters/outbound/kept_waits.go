package outbound

import (
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/hex"
	"errors"
	"fmt"

	"github.com/redis/go-redis/v9"
)

// Paused jobs' waits, kept with the jobs (decision D38).

// ddlWaits is the table waits are kept in: taken holds the token of the
// engine that claimed a wait, so only one resumes it.
func ddlWaits(dialect string) string {
	switch dialect {
	case "sqlserver":
		return `IF NOT EXISTS (SELECT * FROM sysobjects WHERE name='octopus_waits' and xtype='U')
		BEGIN
			CREATE TABLE octopus_waits (
				job_id NVARCHAR(255) PRIMARY KEY,
				workflow_name NVARCHAR(255) NOT NULL,
				body NVARCHAR(MAX) NOT NULL,
				taken NVARCHAR(64)
			)
		END`
	case "mysql":
		return `CREATE TABLE IF NOT EXISTS octopus_waits (
			job_id VARCHAR(255) PRIMARY KEY,
			workflow_name VARCHAR(255) NOT NULL,
			body LONGTEXT NOT NULL,
			taken VARCHAR(64)
		)`
	default:
		return `CREATE TABLE IF NOT EXISTS octopus_waits (
			job_id VARCHAR(255) PRIMARY KEY,
			workflow_name VARCHAR(255) NOT NULL,
			body TEXT NOT NULL,
			taken VARCHAR(64)
		)`
	}
}

// newWaitToken is a claim token no other engine will make.
func newWaitToken() string {
	b := make([]byte, 16)
	_, _ = rand.Read(b)
	return hex.EncodeToString(b)
}

// KeepsWaits is whether the store has a database to keep waits in; one that
// couldn't be opened keeps jobs, and waits, in memory only.
func (s *RelationalStateStore) KeepsWaits() bool { return s.db != nil }

// KeepsWaits: a Redis store is connected when it exists.
func (s *RedisStateStore) KeepsWaits() bool { return s.client != nil }

func (s *RelationalStateStore) ph(i int) string { return s.dialect.Placeholder(i) }

// SaveWait keeps a paused job's wait (D38).
func (s *RelationalStateStore) SaveWait(ctx context.Context, jobID, workflowName, body string) error {
	if s.db == nil {
		return errors.New("no database to keep waits in")
	}
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer func() { _ = tx.Rollback() }()
	if _, err := tx.ExecContext(ctx, fmt.Sprintf("DELETE FROM octopus_waits WHERE job_id = %s", s.ph(1)), jobID); err != nil {
		return err
	}
	if _, err := tx.ExecContext(ctx, fmt.Sprintf(
		"INSERT INTO octopus_waits (job_id, workflow_name, body) VALUES (%s, %s, %s)", s.ph(1), s.ph(2), s.ph(3)),
		jobID, workflowName, body); err != nil {
		return err
	}
	return tx.Commit()
}

// TakeWait claims the job's wait with a token of this engine's, so of
// several engines taking it at once only one gets it (D38).
func (s *RelationalStateStore) TakeWait(ctx context.Context, jobID string) (string, bool, error) {
	if s.db == nil {
		return "", false, errors.New("no database to keep waits in")
	}
	token := newWaitToken()
	res, err := s.db.ExecContext(ctx, fmt.Sprintf(
		"UPDATE octopus_waits SET taken = %s WHERE job_id = %s AND taken IS NULL", s.ph(1), s.ph(2)), token, jobID)
	if err != nil {
		return "", false, err
	}
	if n, err := res.RowsAffected(); err != nil || n != 1 {
		return "", false, err
	}
	var body string
	err = s.db.QueryRowContext(ctx, fmt.Sprintf(
		"SELECT body FROM octopus_waits WHERE job_id = %s AND taken = %s", s.ph(1), s.ph(2)), jobID, token).Scan(&body)
	if errors.Is(err, sql.ErrNoRows) {
		return "", false, nil
	}
	if err != nil {
		return "", false, err
	}
	if _, err := s.db.ExecContext(ctx, fmt.Sprintf(
		"DELETE FROM octopus_waits WHERE job_id = %s AND taken = %s", s.ph(1), s.ph(2)), jobID, token); err != nil {
		return "", false, err
	}
	return body, true, nil
}

// ListWaits gives every wait no engine has taken (D38).
func (s *RelationalStateStore) ListWaits(ctx context.Context) ([]string, error) {
	if s.db == nil {
		return nil, errors.New("no database to keep waits in")
	}
	rows, err := s.db.QueryContext(ctx, "SELECT body FROM octopus_waits WHERE taken IS NULL")
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []string
	for rows.Next() {
		var b string
		if err := rows.Scan(&b); err == nil {
			out = append(out, b)
		}
	}
	return out, rows.Err()
}

func (s *RedisStateStore) waitsKey() string { return s.prefix + ":waits" }

// SaveWait keeps a paused job's wait in a hash by job ID, with no TTL: a
// wait lasts until it is taken (D38).
func (s *RedisStateStore) SaveWait(ctx context.Context, jobID, _ string, body string) error {
	return s.client.HSet(ctx, s.waitsKey(), jobID, body).Err()
}

// TakeWait reads the wait, then removes it: the engine whose HDEL removed
// it has it (D38).
func (s *RedisStateStore) TakeWait(ctx context.Context, jobID string) (string, bool, error) {
	body, err := s.client.HGet(ctx, s.waitsKey(), jobID).Result()
	if errors.Is(err, redis.Nil) {
		return "", false, nil
	}
	if err != nil {
		return "", false, err
	}
	n, err := s.client.HDel(ctx, s.waitsKey(), jobID).Result()
	if err != nil {
		return "", false, err
	}
	return body, n == 1, nil
}

// ListWaits gives every kept wait (D38).
func (s *RedisStateStore) ListWaits(ctx context.Context) ([]string, error) {
	return s.client.HVals(ctx, s.waitsKey()).Result()
}
