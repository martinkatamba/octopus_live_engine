package models

import (
	"fmt"
	"os"
	"sort"
	"strings"
)

// D30: who called, and how. The rules a blueprint's auth settings follow,
// shared by Validate and the middleware.

// AuditFieldNames are the names an audit's `fields` may list.
var AuditFieldNames = []string{"job_id", "route", "method", "status_code", "duration_ms", "client_ip", "auth", "client_id", "user_id"}

// DefaultAuditFields is the audit payload without `fields`, the same in every engine.
var DefaultAuditFields = []string{"job_id", "route", "method", "status_code", "duration_ms", "auth", "client_id", "user_id"}

// AuditCredentialHeaders are headers an audit never records; the auth
// middlewares' own headers are refused too.
var AuditCredentialHeaders = []string{"Authorization", "Cookie", "Proxy-Authorization", "X-API-Key"}

// AuditField is one entry of an audit's `fields`: Kind is "name", "claim",
// "header" or "query"; Key is what it arrives under.
type AuditField struct {
	Kind string
	Key  string
}

// DefaultAuditFieldList is DefaultAuditFields as AuditFields.
func DefaultAuditFieldList() []AuditField {
	out := make([]AuditField, len(DefaultAuditFields))
	for i, n := range DefaultAuditFields {
		out[i] = AuditField{Kind: "name", Key: n}
	}
	return out
}

// ParseAuditFields reads an audit's `fields`: the default set when nil.
// Refused, as the core refuses them: a value that isn't a list of strings,
// an unknown name or prefix, two fields arriving under one name, and a
// header in credentialHeaders (compared case-insensitively).
func ParseAuditFields(value interface{}, credentialHeaders []string) ([]AuditField, error) {
	if value == nil {
		return DefaultAuditFieldList(), nil
	}
	items, ok := value.([]interface{})
	if !ok {
		if strs, isStrs := value.([]string); isStrs {
			for _, s := range strs {
				items = append(items, s)
			}
		} else {
			return nil, fmt.Errorf("fields must be a list")
		}
	}
	out := make([]AuditField, 0, len(items))
	for _, item := range items {
		s, isStr := item.(string)
		if !isStr {
			return nil, fmt.Errorf("audit field %v is not a string", item)
		}
		entry := strings.TrimSpace(s)
		var f AuditField
		if prefix, name, found := strings.Cut(entry, ":"); found {
			prefix, name = strings.TrimSpace(prefix), strings.TrimSpace(name)
			switch prefix {
			case "claim", "header", "query":
			default:
				return nil, fmt.Errorf("unknown audit field prefix %q in %q; use claim:, header: or query:", prefix, entry)
			}
			if name == "" {
				return nil, fmt.Errorf("audit field %q names nothing", entry)
			}
			if prefix == "header" {
				for _, h := range credentialHeaders {
					if strings.EqualFold(h, name) {
						return nil, fmt.Errorf("audit field %q would record a credential; an audit never records the %s header", entry, name)
					}
				}
			}
			f = AuditField{Kind: prefix, Key: name}
		} else {
			known := false
			for _, n := range AuditFieldNames {
				if n == entry {
					known = true
				}
			}
			if !known {
				return nil, fmt.Errorf("unknown audit field %q; use one of %s, or claim:, header: or query:", entry, strings.Join(AuditFieldNames, ", "))
			}
			f = AuditField{Kind: "name", Key: entry}
		}
		for _, prev := range out {
			if prev.Key == f.Key {
				return nil, fmt.Errorf("two audit fields arrive as %q; list each name once", f.Key)
			}
		}
		out = append(out, f)
	}
	return out, nil
}

// NamedKey is an API key given by name (D30).
type NamedKey struct {
	Name string
	Key  string
}

// APIKeysEnv is the environment variable an API key middleware reads its
// keys from when its config gives none: `name=key` pairs, separated by commas.
const APIKeysEnv = "OCTOPUS_API_KEYS"

// ParseAPIKeys reads an API key middleware's keys: `api_keys` wins over
// `valid_keys`; each may be a list or a map from a name to a key. With
// neither, the keys come from OCTOPUS_API_KEYS, as jwt_secret falls back to
// OCTOPUS_JWT_SECRET. Refused: a map with an empty name or key, a key that
// isn't a string, and one key under two names. Named keys come sorted by name.
func ParseAPIKeys(config map[string]interface{}) (listed []string, named []NamedKey, err error) {
	return ParseAPIKeysFrom(config, os.Getenv(APIKeysEnv))
}

// ParseAPIKeysFrom is ParseAPIKeys with env as the value of OCTOPUS_API_KEYS.
func ParseAPIKeysFrom(config map[string]interface{}, env string) (listed []string, named []NamedKey, err error) {
	value := config["api_keys"]
	if value == nil {
		value = config["valid_keys"]
	}
	if value == nil {
		named, err = ParseAPIKeysEnv(env)
		return nil, named, err
	}
	switch v := value.(type) {
	case []interface{}:
		for _, k := range v {
			if s, isStr := k.(string); isStr {
				listed = append(listed, s)
			}
		}
	case []string:
		listed = append(listed, v...)
	case map[string]interface{}:
		names := make([]string, 0, len(v))
		for n := range v {
			names = append(names, n)
		}
		sort.Strings(names)
		byKey := map[string]string{}
		for _, n := range names {
			if strings.TrimSpace(n) == "" {
				return nil, nil, fmt.Errorf("an API key's name can't be empty")
			}
			key, isStr := v[n].(string)
			if v[n] == nil || (isStr && key == "") {
				return nil, nil, fmt.Errorf("API key %q is empty", n)
			}
			if !isStr {
				return nil, nil, fmt.Errorf("API key %q must be a string", n)
			}
			if other, dup := byKey[key]; dup {
				return nil, nil, fmt.Errorf("API keys %q and %q are the same key; give each caller its own", other, n)
			}
			byKey[key] = n
			named = append(named, NamedKey{Name: n, Key: key})
		}
	}
	return listed, named, nil
}

// ParseAPIKeysEnv reads the keys in OCTOPUS_API_KEYS: `name=key` pairs
// separated by commas, in their order. Spaces around a name or key are
// dropped, and so are empty entries; a key may hold `=` but not `,`, `:` or
// `|` (`:` and `|` are kept for roles). Refused: an entry without a name, an
// empty key, a key with `:` or `|`, a name used twice and one key under two
// names. A message never shows a key.
func ParseAPIKeysEnv(value string) ([]NamedKey, error) {
	var named []NamedKey
	i := 0
	for _, entry := range strings.Split(value, ",") {
		entry = strings.TrimSpace(entry)
		if entry == "" {
			continue
		}
		i++
		name, key, found := strings.Cut(entry, "=")
		name, key = strings.TrimSpace(name), strings.TrimSpace(key)
		if !found || name == "" {
			return nil, fmt.Errorf("%s: entry %d has no name; write name=key", APIKeysEnv, i)
		}
		if key == "" {
			return nil, fmt.Errorf("%s: API key %q is empty", APIKeysEnv, name)
		}
		if strings.ContainsAny(key, ":|") {
			return nil, fmt.Errorf("%s: API key %q holds ':' or '|', which are kept for roles", APIKeysEnv, name)
		}
		for _, nk := range named {
			if nk.Name == name {
				return nil, fmt.Errorf("%s: API key %q is given twice", APIKeysEnv, name)
			}
			if nk.Key == key {
				return nil, fmt.Errorf("%s: API keys %q and %q are the same key; give each caller its own", APIKeysEnv, nk.Name, name)
			}
		}
		named = append(named, NamedKey{Name: name, Key: key})
	}
	return named, nil
}

func middlewareKey(name string) string {
	return strings.ToLower(strings.ReplaceAll(strings.ReplaceAll(strings.TrimSpace(name), "_", ""), "-", ""))
}

// AuthKind is "jwt" or "api_key" for a built-in auth middleware's name, else "".
func AuthKind(name string) string {
	switch middlewareKey(name) {
	case "bearerauthandclaimsmiddleware", "bearerauth", "bearerauthandclaims", "bearerauthmiddleware", "jwtauthmiddleware", "jwtauth":
		return "jwt"
	case "apikeyauthmiddleware", "apikeyauth", "apikey", "apikeyauthmw":
		return "api_key"
	}
	return ""
}

// IsAuditMiddleware reports whether an entry is a response audit.
func IsAuditMiddleware(m MiddlewareConfig) bool {
	switch middlewareKey(m.Name) {
	case "responseauditmiddleware", "responseaudit", "auditlogmiddleware", "auditmiddleware":
		return true
	}
	return strings.EqualFold(m.Type, "post-request") && m.Activity != ""
}

func stringFrom(config map[string]interface{}, key, def string) string {
	if s, ok := config[key].(string); ok && s != "" {
		return s
	}
	return def
}

// validateAuthSettings makes D30's load checks: the top-level `auth`, API
// keys by name, and an audit's `fields`.
func (b *WorkflowBlueprint) validateAuthSettings() error {
	switch strings.ToLower(strings.TrimSpace(b.Auth)) {
	case "", "all", "any":
	default:
		return fmt.Errorf("blueprint %q: auth must be all or any, not %q", b.WorkflowName, b.Auth)
	}
	credentials := append([]string{}, AuditCredentialHeaders...)
	for _, m := range b.Middlewares {
		switch AuthKind(m.Name) {
		case "api_key":
			if _, _, err := ParseAPIKeys(m.Config); err != nil {
				return fmt.Errorf("blueprint %q middleware %q: %v", b.WorkflowName, m.Name, err)
			}
			credentials = append(credentials, stringFrom(m.Config, "header_name", "X-API-Key"))
		case "jwt":
			credentials = append(credentials, stringFrom(m.Config, "token_header", "Authorization"))
		}
	}
	for _, m := range b.Middlewares {
		if !IsAuditMiddleware(m) {
			continue
		}
		if _, err := ParseAuditFields(m.Config["fields"], credentials); err != nil {
			return fmt.Errorf("blueprint %q middleware %q: %v", b.WorkflowName, m.Name, err)
		}
	}
	return nil
}

// AuthAny reports `auth: any` on the blueprint.
func (b *WorkflowBlueprint) AuthAny() bool {
	return strings.EqualFold(strings.TrimSpace(b.Auth), "any")
}
