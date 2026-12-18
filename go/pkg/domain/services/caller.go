package services

import (
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"fmt"
	"strings"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
)

// The context keys an auth middleware records the caller under (D30).
const (
	CallerAuth     = "auth"
	CallerClientID = "client_id"
	CallerUserID   = "user_id"
)

// AuthCheckName is the auth check's name in the chain. Nobody declares it.
const AuthCheckName = "octopus:auth_check"

// APIKeyFingerprint is the client_id of a caller whose key was given in a
// list (D30): `key:` and the first 8 hex digits of its SHA-256, enough to
// tell keys apart and see which to rotate, never enough to use.
func APIKeyFingerprint(key string) string {
	sum := sha256.Sum256([]byte(key))
	return "key:" + hex.EncodeToString(sum[:4])
}

// match is the client_id of the caller with key, or "" when no key matches.
// Keys are compared in constant time.
func (m *ApiKeyAuthMiddleware) match(key string) string {
	if key == "" {
		return ""
	}
	presented := []byte(key)
	for _, nk := range m.NamedKeys {
		if subtle.ConstantTimeCompare([]byte(nk.Key), presented) == 1 {
			return nk.Name
		}
	}
	for k := range m.ValidKeys {
		if subtle.ConstantTimeCompare([]byte(k), presented) == 1 {
			return APIKeyFingerprint(k)
		}
	}
	return ""
}

// firstClaim is the first of names the claims hold a value for.
func firstClaim(claims map[string]interface{}, names ...string) interface{} {
	for _, n := range names {
		if v, ok := claims[n]; ok && v != nil {
			return v
		}
	}
	return nil
}

// buildAudit builds a blueprint's response audit with its `fields`, which
// were checked when the blueprint loaded.
func buildAudit(cfg models.MiddlewareConfig, executor ports.IActivityExecutor, dispatcher ports.IAsyncActivityDispatcher) *ResponseAuditMiddleware {
	mw := NewResponseAuditMiddleware(cfg.Activity, cfg.IsAsync, cfg.Excludes, executor, dispatcher)
	if fields, err := models.ParseAuditFields(cfg.Config["fields"], nil); err == nil {
		mw.Fields = fields
	}
	return mw
}

// Payload is what the audit activity gets: each of the audit's fields under
// its name, null when the request has no value for it (D30).
func (m *ResponseAuditMiddleware) Payload(c *gin.Context, path string, durationMs float64) map[string]interface{} {
	text := func(s string) interface{} {
		if s == "" {
			return nil
		}
		return s
	}
	out := make(map[string]interface{}, len(m.Fields))
	for _, f := range m.Fields {
		var v interface{}
		switch f.Kind {
		case "name":
			switch f.Key {
			case "route":
				v = path
			case "method":
				v = c.Request.Method
			case "status_code":
				v = c.Writer.Status()
			case "duration_ms":
				v = durationMs
			case "client_ip":
				v = text(c.ClientIP())
			default:
				v, _ = c.Get(f.Key)
			}
		case "claim":
			if claims, ok := c.Get("auth_claims"); ok {
				if cm, isMap := claims.(map[string]interface{}); isMap {
					v = cm[f.Key]
				}
			}
		case "header":
			v = text(c.GetHeader(f.Key))
		case "query":
			v = text(c.Query(f.Key))
		}
		out[f.Key] = v
	}
	return out
}

// AuthCover is what an auth middleware covers, for the auth check.
type AuthCover struct {
	Name           string
	Excludes       []string
	Includes       []string
	AllowAnonymous bool
	// Credential is what a caller sends it, for the refusal ("an X-API-Key header").
	Credential string
	// Header is the header its credential comes in; empty when unknown (a
	// middleware registered in code as auth).
	Header string
}

func withArticle(s string) string {
	if s != "" && strings.ContainsRune("aeiouxAEIOUX", rune(s[0])) {
		return "an " + s
	}
	return "a " + s
}

func either(items []string) string {
	switch len(items) {
	case 0:
		return ""
	case 1:
		return items[0]
	}
	return strings.Join(items[:len(items)-1], ", ") + " or " + items[len(items)-1]
}

// AuthCoverFor is what cfg covers as an auth middleware (D30), and false
// when it isn't one. codeAuth maps the names of middleware registered in
// code as auth to what a caller sends them; a name there wins over a
// built-in's.
func AuthCoverFor(cfg models.MiddlewareConfig, codeAuth map[string]string) (AuthCover, bool) {
	name := strings.TrimSpace(cfg.Name)
	var credential, header string
	if cred, ok := codeAuth[name]; ok {
		credential = strings.TrimSpace(cred)
		if credential == "" {
			credential = "credentials for " + name
		}
	} else {
		switch builtinMiddlewareNames[MiddlewareNameKey(name)] {
		case "BearerAuthAndClaimsMiddleware":
			header = getStringFromMap(cfg.Config, "token_header", "Authorization")
			credential = withArticle(header + " bearer token")
		case "ApiKeyAuthMiddleware":
			header = getStringFromMap(cfg.Config, "header_name", "X-API-Key")
			credential = withArticle(header + " header")
		default:
			return AuthCover{}, false
		}
	}
	return AuthCover{
		Name:           name,
		Excludes:       cfg.Excludes,
		Includes:       cfg.Includes,
		AllowAnonymous: getBoolFromMap(cfg.Config, "allow_anonymous", false),
		Credential:     credential,
		Header:         header,
	}, true
}

// AuthCheckMiddleware runs after the last auth middleware when one comes
// from a blueprint with `auth: any` (D30). On a path at least one of them
// covers, it refuses a request with two credentials (400) and, unless every
// covering middleware allows anonymous callers, a request no middleware
// recorded a caller for (401 UserNotAuthenticated, naming what the path
// accepts).
type AuthCheckMiddleware struct {
	Covers           []AuthCover
	Exceptions       []models.MiddlewareExceptionConfig
	ActivityExecutor ports.IActivityExecutor
	Dispatcher       ports.IAsyncActivityDispatcher
}

func (m *AuthCheckMiddleware) Handler() gin.HandlerFunc {
	return func(c *gin.Context) {
		path := c.Request.URL.Path
		var covering []AuthCover
		for _, cv := range m.Covers {
			if !DefaultRouteMatcher.ShouldSkip(path, cv.Excludes, cv.Includes) {
				covering = append(covering, cv)
			}
		}
		if len(covering) == 0 {
			c.Next()
			return
		}

		var presented, seen []string
		for _, cv := range covering {
			h := strings.ToLower(cv.Header)
			if h == "" || hasString(seen, h) || c.GetHeader(cv.Header) == "" {
				continue
			}
			seen = append(seen, h)
			presented = append(presented, cv.Credential)
		}
		if len(presented) > 1 {
			RespondMiddlewareError(c, NewBadRequestException(fmt.Sprintf("Send one credential, not several: this request has %s", strings.Join(presented, " and "))), m.Exceptions, m.ActivityExecutor, m.Dispatcher)
			return
		}

		allAnonymous := true
		for _, cv := range covering {
			allAnonymous = allAnonymous && cv.AllowAnonymous
		}
		if v, ok := c.Get(CallerAuth); allAnonymous || (ok && v != nil) {
			c.Next()
			return
		}
		var accepted []string
		for _, cv := range covering {
			if !hasString(accepted, cv.Credential) {
				accepted = append(accepted, cv.Credential)
			}
		}
		RespondMiddlewareError(c, NewUserNotAuthenticated("Authentication required: send "+either(accepted)), m.Exceptions, m.ActivityExecutor, m.Dispatcher)
	}
}

func hasString(items []string, s string) bool {
	for _, it := range items {
		if it == s {
			return true
		}
	}
	return false
}

// BuildAuthCheck is the engine's check that someone authenticated (D30),
// for the middleware configs in chain order, and the index it goes after
// (the last auth middleware's). ok is false when no auth middleware among
// them comes from a blueprint with `auth: any`: with `all`, each refuses a
// missing credential itself. Its refusals follow the auth middlewares'
// exceptions.
func BuildAuthCheck(configs []models.MiddlewareConfig, codeAuth map[string]string, executor ports.IActivityExecutor, dispatcher ports.IAsyncActivityDispatcher) (after int, check *AuthCheckMiddleware, ok bool) {
	check = &AuthCheckMiddleware{ActivityExecutor: executor, Dispatcher: dispatcher}
	after = -1
	for i, cfg := range configs {
		cover, isAuth := AuthCoverFor(cfg, codeAuth)
		if !isAuth {
			continue
		}
		after = i
		if strings.EqualFold(strings.TrimSpace(cfg.AuthMode), "any") {
			check.Covers = append(check.Covers, cover)
			check.Exceptions = append(check.Exceptions, cfg.Exceptions...)
		}
	}
	if len(check.Covers) == 0 {
		return 0, nil, false
	}
	return after, check, true
}
