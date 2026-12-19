package services

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"log"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// D31: the roles of an API key's caller, and keys a lookup activity finds.

// KeyLookupCacheMax is how many found callers a lookup keeps at most.
const KeyLookupCacheMax = 10_000

// NewApiKeyLookupFailed is the answer when an API key middleware's lookup
// activity fails, is missing or answers nonsense: the key couldn't be
// checked, so the client may retry.
func NewApiKeyLookupFailed() *OctopusMiddlewareError {
	return &OctopusMiddlewareError{
		Name:    "ApiKeyLookupFailed",
		Code:    http.StatusServiceUnavailable,
		Message: "The API key couldn't be checked; try again later",
		Details: make(map[string]interface{}),
		Headers: make(map[string]string),
	}
}

// APIKeySHA256 is a key's SHA-256 in lowercase hex, what a lookup activity
// gets in place of the key.
func APIKeySHA256(key string) string {
	sum := sha256.Sum256([]byte(key))
	return hex.EncodeToString(sum[:])
}

// keyCaller is who a key belongs to.
type keyCaller struct {
	clientID string
	roles    []string
}

type cachedCaller struct {
	at     time.Time
	caller keyCaller
}

// keyLookup asks an activity about keys no static key matches. It is
// never a job, a trace or a log line; neither the hash nor the answer is
// kept, apart from the cache of found callers.
type keyLookup struct {
	activity      string
	cacheFor      time.Duration
	mu            sync.Mutex
	cache         map[string]cachedCaller
	missingLogged sync.Once
}

// rolesFromClaims are a token's roles: its `roles` claim, else `role`; a
// list, or one role.
func rolesFromClaims(claims map[string]interface{}) []string {
	r, ok := claims["roles"]
	if !ok || r == nil {
		r = claims["role"]
	}
	switch roles := r.(type) {
	case nil:
		return []string{}
	case []interface{}:
		out := make([]string, 0, len(roles))
		for _, item := range roles {
			if item != nil {
				out = append(out, fmt.Sprint(item))
			}
		}
		return out
	case []string:
		return append([]string{}, roles...)
	default:
		return []string{fmt.Sprint(roles)}
	}
}

// callerFromAnswer reads a lookup activity's answer: nil for an unknown key
// (nothing, or only nulls), else the caller. An answer without a client_id,
// or with roles that aren't names, is an error.
func callerFromAnswer(answer map[string]interface{}) (*keyCaller, error) {
	known := false
	for _, v := range answer {
		known = known || v != nil
	}
	if !known {
		return nil, nil
	}
	clientID, _ := answer["client_id"].(string)
	if strings.TrimSpace(clientID) == "" {
		return nil, errors.New("answered without a client_id (a non-empty string)")
	}
	caller := &keyCaller{clientID: clientID, roles: []string{}}
	switch roles := answer["roles"].(type) {
	case nil:
	case []interface{}:
		for _, r := range roles {
			s, isStr := r.(string)
			if !isStr || strings.TrimSpace(s) == "" {
				return nil, errors.New("answered roles that aren't a list of names")
			}
			caller.roles = append(caller.roles, strings.TrimSpace(s))
		}
	case []string:
		for _, s := range roles {
			if strings.TrimSpace(s) == "" {
				return nil, errors.New("answered roles that aren't a list of names")
			}
			caller.roles = append(caller.roles, strings.TrimSpace(s))
		}
	default:
		return nil, errors.New("answered roles that aren't a list of names")
	}
	return caller, nil
}

// SetLookup makes the middleware ask activity about keys no static key
// matches, remembering found callers for cacheSeconds (none when 0).
func (m *ApiKeyAuthMiddleware) SetLookup(activity string, cacheSeconds int) {
	activity = strings.TrimSpace(activity)
	if activity == "" {
		m.lookup = nil
		return
	}
	m.lookup = &keyLookup{
		activity: activity,
		cacheFor: time.Duration(cacheSeconds) * time.Second,
		cache:    map[string]cachedCaller{},
	}
}

// staticCaller is the caller with one of the static keys, or nil. Keys are
// compared in constant time.
func (m *ApiKeyAuthMiddleware) staticCaller(key string) *keyCaller {
	if key == "" {
		return nil
	}
	for _, nk := range m.NamedKeys {
		if constantTimeEqual(nk.Key, key) {
			return &keyCaller{clientID: nk.Name, roles: append([]string{}, m.KeyRoles[nk.Name]...)}
		}
	}
	for k := range m.ValidKeys {
		if constantTimeEqual(k, key) {
			return &keyCaller{clientID: APIKeyFingerprint(k), roles: []string{}}
		}
	}
	return nil
}

// find asks the lookup activity about key. A nil caller and nil error mean
// an unknown key; the error is what to answer otherwise.
func (m *ApiKeyAuthMiddleware) find(c *gin.Context, key string) (*keyCaller, *OctopusMiddlewareError) {
	l := m.lookup
	digest := APIKeySHA256(key)
	now := time.Now()
	l.mu.Lock()
	if hit, ok := l.cache[digest]; ok {
		if now.Sub(hit.at) < l.cacheFor {
			l.mu.Unlock()
			found := hit.caller
			return &found, nil
		}
		delete(l.cache, digest)
	}
	l.mu.Unlock()

	if m.ActivityExecutor == nil || !m.ActivityExecutor.HasActivity(l.activity) {
		l.missingLogged.Do(func() {
			log.Printf("⚠️ ApiKeyAuthMiddleware's activity %q isn't registered; keys no static key matches are answered 503", l.activity)
		})
		return nil, NewApiKeyLookupFailed()
	}
	payload := map[string]interface{}{
		"key_sha256": digest,
		"header":     m.HeaderName,
		"route":      c.Request.URL.Path,
		"method":     c.Request.Method,
	}
	answer, err := m.ActivityExecutor.ExecuteActivity(c.Request.Context(), l.activity, payload)
	if err != nil {
		if mapped := m.mappedLookupError(err); mapped != nil {
			return nil, mapped
		}
		log.Printf("⚠️ ApiKeyAuthMiddleware's activity %q failed: %v", l.activity, err)
		return nil, NewApiKeyLookupFailed()
	}
	caller, bad := callerFromAnswer(answer)
	if bad != nil {
		log.Printf("⚠️ ApiKeyAuthMiddleware's activity %q %v", l.activity, bad)
		return nil, NewApiKeyLookupFailed()
	}
	if caller != nil && l.cacheFor > 0 {
		l.mu.Lock()
		if len(l.cache) >= KeyLookupCacheMax {
			for h, v := range l.cache {
				if now.Sub(v.at) >= l.cacheFor {
					delete(l.cache, h)
				}
			}
		}
		if len(l.cache) >= KeyLookupCacheMax {
			var oldest string
			for h, v := range l.cache {
				if oldest == "" || v.at.Before(l.cache[oldest].at) {
					oldest = h
				}
			}
			delete(l.cache, oldest)
		}
		l.cache[digest] = cachedCaller{at: now, caller: *caller}
		l.mu.Unlock()
	}
	return caller, nil
}

// mappedLookupError is the lookup activity's own error as the middleware's
// `exceptions` name it, matched as a step's are (an error's name in its
// Unwrap chain, or a part of its message), or nil. Without a code it is a
// 503; RespondMiddlewareError applies the entry's code and message.
func (m *ApiKeyAuthMiddleware) mappedLookupError(err error) *OctopusMiddlewareError {
	var names []string
	for e := err; e != nil; e = errors.Unwrap(e) {
		if mwErr, ok := e.(*OctopusMiddlewareError); ok && mwErr.Name != "" {
			names = append(names, mwErr.Name)
		}
	}
	text := strings.ToLower(err.Error())
	for _, ec := range m.Exceptions {
		if ec.Exception == "" {
			continue
		}
		matched := strings.Contains(text, strings.ToLower(ec.Exception))
		for _, n := range names {
			matched = matched || strings.EqualFold(n, ec.Exception)
		}
		if matched {
			return &OctopusMiddlewareError{
				Name:    ec.Exception,
				Code:    http.StatusServiceUnavailable,
				Message: err.Error(),
				Details: make(map[string]interface{}),
				Headers: make(map[string]string),
				Cause:   err,
			}
		}
	}
	return nil
}

// roleHeaderConfig is a RoleAuthorizationMiddleware's `roles_header`, and
// whether the blueprint gave one.
func roleHeaderConfig(cfg models.MiddlewareConfig) (string, bool) {
	if s, ok := cfg.Config["roles_header"].(string); ok && strings.TrimSpace(s) != "" {
		return strings.TrimSpace(s), true
	}
	return "X-User-Roles", false
}
