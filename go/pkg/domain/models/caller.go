package models

import (
	"fmt"
	"math"
	"os"
	"sort"
	"strings"
)

// D30: who called, and how. The rules a blueprint's auth settings follow,
// shared by Validate and the middleware.

// AuditFieldNames are the names an audit's `fields` may list.
var AuditFieldNames = []string{"job_id", "route", "method", "status_code", "duration_ms", "client_ip", "auth", "client_id", "user_id", "roles"}

// DefaultAuditFields is the audit payload without `fields`, the same in every
// engine. `roles` (D31) is an audit field but not a default one.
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

// APIKeys are an API key middleware's keys: those given in a list, those
// given by name (D30), and the roles of the caller with a named key, by its
// name (D31).
type APIKeys struct {
	Listed []string
	Named  []NamedKey
	Roles  map[string][]string
}

// APIKeysEnv is the environment variable an API key middleware reads its
// keys from when its config gives none: `name=key` or `name=key:role1|role2`
// pairs, separated by commas.
const APIKeysEnv = "OCTOPUS_API_KEYS"

// ParseAPIKeys is ReadAPIKeys without the keys' roles.
func ParseAPIKeys(config map[string]interface{}) (listed []string, named []NamedKey, err error) {
	keys, err := ReadAPIKeys(config)
	return keys.Listed, keys.Named, err
}

// ParseAPIKeysFrom is ReadAPIKeysFrom without the keys' roles.
func ParseAPIKeysFrom(config map[string]interface{}, env string) (listed []string, named []NamedKey, err error) {
	keys, err := ReadAPIKeysFrom(config, env)
	return keys.Listed, keys.Named, err
}

// ParseAPIKeysEnv is ReadAPIKeysEnv without the keys' roles.
func ParseAPIKeysEnv(value string) ([]NamedKey, error) {
	keys, err := ReadAPIKeysEnv(value)
	return keys.Named, err
}

// ReadAPIKeys reads an API key middleware's keys: `api_keys` wins over
// `valid_keys`; each may be a list or a map from a name to a key (D30), or to
// `{key, roles}` (D31). With neither, the keys come from OCTOPUS_API_KEYS, as
// jwt_secret falls back to OCTOPUS_JWT_SECRET. Refused: a map with an empty
// name or key, a key that isn't a string, one key under two names, and roles
// that aren't a list of plain names. Named keys come sorted by name.
func ReadAPIKeys(config map[string]interface{}) (APIKeys, error) {
	return ReadAPIKeysFrom(config, os.Getenv(APIKeysEnv))
}

// ReadAPIKeysFrom is ReadAPIKeys with env as the value of OCTOPUS_API_KEYS.
func ReadAPIKeysFrom(config map[string]interface{}, env string) (APIKeys, error) {
	value := config["api_keys"]
	if value == nil {
		value = config["valid_keys"]
	}
	if value == nil {
		return ReadAPIKeysEnv(env)
	}
	keys := APIKeys{Roles: map[string][]string{}}
	switch v := value.(type) {
	case string:
		if v != "" {
			keys.Listed = append(keys.Listed, v)
		}
	case []interface{}:
		for _, k := range v {
			if s, isStr := k.(string); isStr && s != "" {
				keys.Listed = append(keys.Listed, s)
			}
		}
	case []string:
		for _, s := range v {
			if s != "" {
				keys.Listed = append(keys.Listed, s)
			}
		}
	case map[string]interface{}:
		names := make([]string, 0, len(v))
		for n := range v {
			names = append(names, n)
		}
		sort.Strings(names)
		for _, n := range names {
			if strings.TrimSpace(n) == "" {
				return APIKeys{}, fmt.Errorf("an API key's name can't be empty")
			}
			key, roles, err := namedKeyFrom(n, v[n])
			if err != nil {
				return APIKeys{}, err
			}
			if err := keys.add(n, key, roles); err != nil {
				return APIKeys{}, err
			}
		}
	}
	return keys, nil
}

// namedKeyFrom reads one entry of an `api_keys` map: a key, or `{key, roles}`.
func namedKeyFrom(name string, entry interface{}) (string, []string, error) {
	fields, isMap := entry.(map[string]interface{})
	if !isMap {
		key, err := keyString(name, entry)
		return key, nil, err
	}
	others := make([]string, 0, len(fields))
	for k := range fields {
		if k != "key" && k != "roles" {
			others = append(others, k)
		}
	}
	if len(others) > 0 {
		sort.Strings(others)
		return "", nil, fmt.Errorf("API key %q has %q; give only key and roles", name, others[0])
	}
	key, err := keyString(name, fields["key"])
	if err != nil {
		return "", nil, err
	}
	var roles []string
	switch raw := fields["roles"].(type) {
	case nil:
	case []interface{}:
		for _, r := range raw {
			s, isStr := r.(string)
			if !isStr {
				return "", nil, fmt.Errorf("the roles of API key %q must be a list of names", name)
			}
			role, err := checkRole(name, s)
			if err != nil {
				return "", nil, err
			}
			roles = append(roles, role)
		}
	default:
		return "", nil, fmt.Errorf("the roles of API key %q must be a list of names", name)
	}
	return key, roles, nil
}

func keyString(name string, value interface{}) (string, error) {
	key, isStr := value.(string)
	if value == nil || (isStr && key == "") {
		return "", fmt.Errorf("API key %q is empty", name)
	}
	if !isStr {
		return "", fmt.Errorf("API key %q must be a string", name)
	}
	return key, nil
}

// checkRole is a role of a named key: not empty, and without `,`, `:` or
// `|`, which separate keys and roles in OCTOPUS_API_KEYS (D31).
func checkRole(name, role string) (string, error) {
	role = strings.TrimSpace(role)
	if role == "" {
		return "", fmt.Errorf("API key %q has an empty role", name)
	}
	if strings.ContainsAny(role, ",:|") {
		return "", fmt.Errorf("API key %q has a role holding ',', ':' or '|'", name)
	}
	return role, nil
}

func (k *APIKeys) add(name, key string, roles []string) error {
	for _, other := range k.Named {
		if other.Key == key {
			return fmt.Errorf("API keys %q and %q are the same key; give each caller its own", other.Name, name)
		}
	}
	k.Named = append(k.Named, NamedKey{Name: name, Key: key})
	if len(roles) > 0 {
		k.Roles[name] = roles
	}
	return nil
}

// ReadAPIKeysEnv reads the keys in OCTOPUS_API_KEYS: `name=key` or
// `name=key:role1|role2` pairs separated by commas, in their order. Spaces
// around a name, key or role are dropped, and so are empty entries; a key may
// hold `=` but not `,`, `:` or `|`. Refused: an entry without a name, an
// empty key, a key with `|`, an empty role, a name used twice and one key
// under two names. A message never shows a key.
func ReadAPIKeysEnv(value string) (APIKeys, error) {
	keys := APIKeys{Roles: map[string][]string{}}
	i := 0
	for _, entry := range strings.Split(value, ",") {
		entry = strings.TrimSpace(entry)
		if entry == "" {
			continue
		}
		i++
		name, rest, found := strings.Cut(entry, "=")
		name = strings.TrimSpace(name)
		if !found || name == "" {
			return APIKeys{}, fmt.Errorf("%s: entry %d has no name; write name=key", APIKeysEnv, i)
		}
		key, rolesText, hasRoles := strings.Cut(rest, ":")
		key = strings.TrimSpace(key)
		if key == "" {
			return APIKeys{}, fmt.Errorf("%s: API key %q is empty", APIKeysEnv, name)
		}
		if strings.Contains(key, "|") {
			return APIKeys{}, fmt.Errorf("%s: API key %q holds ':' or '|', which are kept for roles", APIKeysEnv, name)
		}
		var roles []string
		if hasRoles {
			for _, r := range strings.Split(rolesText, "|") {
				role, err := checkRole(name, r)
				if err != nil {
					return APIKeys{}, fmt.Errorf("%s: %v", APIKeysEnv, err)
				}
				roles = append(roles, role)
			}
		}
		for _, nk := range keys.Named {
			if nk.Name == name {
				return APIKeys{}, fmt.Errorf("%s: API key %q is given twice", APIKeysEnv, name)
			}
		}
		if err := keys.add(name, key, roles); err != nil {
			return APIKeys{}, fmt.Errorf("%s: %v", APIKeysEnv, err)
		}
	}
	return keys, nil
}

// CacheSeconds is an API key middleware's `cache_seconds` (D31): how long a
// caller its lookup activity found is remembered, 0 when not given. Refused:
// anything but a whole number, 0 or more.
func CacheSeconds(config map[string]interface{}) (int, error) {
	bad := fmt.Errorf("cache_seconds must be a whole number of seconds, 0 or more")
	switch v := config["cache_seconds"].(type) {
	case nil:
		return 0, nil
	case int:
		if v >= 0 {
			return v, nil
		}
	case int64:
		if v >= 0 {
			return int(v), nil
		}
	case uint64:
		return int(v), nil
	case float64:
		// A JSON blueprint's numbers.
		if v >= 0 && v == math.Trunc(v) && v <= math.MaxInt32 {
			return int(v), nil
		}
	}
	return 0, bad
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
			if _, err := ReadAPIKeys(m.Config); err != nil {
				return fmt.Errorf("blueprint %q middleware %q: %v", b.WorkflowName, m.Name, err)
			}
			if _, err := CacheSeconds(m.Config); err != nil {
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
