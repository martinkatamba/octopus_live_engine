package models

import (
	"encoding/json"
	"fmt"
	"math"
	"strconv"
	"strings"
)

// A route's files (decisions D43, D45): what `files:` declares, read and
// checked when the blueprint loads, with the same rules and messages as
// Python and the core.

const (
	defaultFileMaxSize  int64   = 10 * 1024 * 1024
	defaultFileMaxCount int     = 10
	defaultFileKeepSecs float64 = 3600
	// Room for a body's text fields and its parts' headers, past its files.
	formRoom int64 = 1024 * 1024
)

var fileKeys = []string{"name", "max_size", "types", "required", "multiple", "max_count", "keep"}

// FileSpec is a file a route takes.
type FileSpec struct {
	// Name is the form field it arrives in, and its key in the job's data.
	Name string
	// MaxSize is the largest file taken, in bytes.
	MaxSize int64
	// Types are the media types taken (image/png, image/*), lower case;
	// empty takes any.
	Types    []string
	Required bool
	// Multiple: several files under the name; the data holds a list.
	Multiple bool
	// MaxCount is, with Multiple, how many.
	MaxCount int
	// KeepSecs is how long the bytes are kept, in seconds.
	KeepSecs float64
}

// Describe is what the file picker in the API docs says: "Takes image/png
// or image/jpeg, up to 5 MB."
func (f FileSpec) Describe() string {
	taken := "any type"
	switch n := len(f.Types); {
	case n == 1:
		taken = f.Types[0]
	case n > 1:
		taken = strings.Join(f.Types[:n-1], ", ") + " or " + f.Types[n-1]
	}
	size := ReadableSize(f.MaxSize)
	if f.Multiple {
		return fmt.Sprintf("Takes up to %d files: %s, up to %s each.", f.MaxCount, taken, size)
	}
	return fmt.Sprintf("Takes %s, up to %s.", taken, size)
}

// ReadableSize is a size as a blueprint would say it: 5 MB, 512 KB, 1500 bytes.
func ReadableSize(n int64) string {
	for _, u := range []struct {
		name   string
		factor int64
	}{{"GB", 1 << 30}, {"MB", 1 << 20}, {"KB", 1 << 10}} {
		if n >= u.factor && n%u.factor == 0 {
			return fmt.Sprintf("%d %s", n/u.factor, u.name)
		}
	}
	return fmt.Sprintf("%d bytes", n)
}

// BodyCap is what a route's body may hold: each file at its largest, plus 1
// MB for the text fields and the parts' headers.
func BodyCap(files []FileSpec) int64 {
	total := formRoom
	for _, f := range files {
		n := f.MaxSize
		if f.Multiple {
			if f.MaxCount > 0 && n > math.MaxInt64/int64(f.MaxCount) {
				return math.MaxInt64
			}
			n *= int64(f.MaxCount)
		}
		if total > math.MaxInt64-n {
			return math.MaxInt64
		}
		total += n
	}
	return total
}

// OpenAPIRequestBody is the route's request body for the API docs: a
// multipart/form-data form with a file picker for each file, saying the
// types and size it takes, and its types in the body's `encoding`.
func OpenAPIRequestBody(files []FileSpec) map[string]interface{} {
	properties := map[string]interface{}{}
	required := []interface{}{}
	encoding := map[string]interface{}{}
	for _, f := range files {
		var prop map[string]interface{}
		if f.Multiple {
			prop = map[string]interface{}{
				"type":        "array",
				"items":       map[string]interface{}{"type": "string", "format": "binary"},
				"maxItems":    f.MaxCount,
				"description": f.Describe(),
			}
		} else {
			prop = map[string]interface{}{"type": "string", "format": "binary", "description": f.Describe()}
		}
		properties[f.Name] = prop
		if len(f.Types) > 0 {
			encoding[f.Name] = map[string]interface{}{"contentType": strings.Join(f.Types, ", ")}
		}
		if f.Required {
			required = append(required, f.Name)
		}
	}
	schema := map[string]interface{}{"type": "object", "properties": properties}
	if len(required) > 0 {
		schema["required"] = required
	}
	media := map[string]interface{}{"schema": schema}
	if len(encoding) > 0 {
		media["encoding"] = encoding
	}
	return map[string]interface{}{
		"required": true,
		"content":  map[string]interface{}{"multipart/form-data": media},
	}
}

// shown is a value as a refusal quotes it: a string in quotes, else JSON.
func shown(v interface{}) string {
	if s, ok := v.(string); ok {
		return "'" + s + "'"
	}
	raw, err := json.Marshal(v)
	if err != nil {
		return fmt.Sprint(v)
	}
	return string(raw)
}

// numberAndUnit splits `2MB`, `1.5 MB` or `30m`.
func numberAndUnit(s string) (float64, string, bool) {
	s = strings.TrimSpace(s)
	end := len(s)
	for i, c := range s {
		if !(c >= '0' && c <= '9' || c == '.') {
			end = i
			break
		}
	}
	num, unit := s[:end], strings.TrimSpace(s[end:])
	parts := strings.Split(num, ".")
	if parts[0] == "" || len(parts) > 2 || (len(parts) == 2 && parts[1] == "") {
		return 0, "", false
	}
	n, err := strconv.ParseFloat(num, 64)
	if err != nil {
		return 0, "", false
	}
	return n, unit, true
}

// number is a YAML or JSON number as a float.
func number(v interface{}) (float64, bool) {
	switch n := v.(type) {
	case int:
		return float64(n), true
	case int64:
		return float64(n), true
	case uint64:
		return float64(n), true
	case float64:
		return n, true
	}
	return 0, false
}

// ParseFileSize reads `max_size`: bytes, or a number with KB, MB or GB
// (1024s; KiB, MiB and GiB say the same).
func ParseFileSize(v interface{}, at string) (int64, error) {
	bad := fmt.Errorf("%s: max_size must be bytes or a size such as 5MB, got %s", at, shown(v))
	n, ok := number(v)
	if s, isText := v.(string); isText {
		num, unit, good := numberAndUnit(s)
		if !good {
			return 0, bad
		}
		var factor float64
		switch strings.ReplaceAll(strings.ToUpper(unit), "I", "") {
		case "", "B":
			factor = 1
		case "KB":
			factor = 1 << 10
		case "MB":
			factor = 1 << 20
		case "GB":
			factor = 1 << 30
		default:
			return 0, bad
		}
		n, ok = num*factor, true
	}
	if !ok {
		return 0, bad
	}
	n = math.Trunc(n)
	if n <= 0 {
		return 0, fmt.Errorf("%s: max_size must be more than 0, got %s", at, shown(v))
	}
	if n >= math.MaxInt64 {
		return math.MaxInt64, nil
	}
	return int64(n), nil
}

// ParseFileKeep reads `keep`: seconds, or a number with s, m or h.
func ParseFileKeep(v interface{}, at string) (float64, error) {
	bad := fmt.Errorf("%s: keep must be seconds or a time such as 30m, got %s", at, shown(v))
	n, ok := number(v)
	if s, isText := v.(string); isText {
		num, unit, good := numberAndUnit(s)
		if !good {
			return 0, bad
		}
		switch strings.ToLower(unit) {
		case "", "s":
			n = num
		case "m":
			n = num * 60
		case "h":
			n = num * 3600
		default:
			return 0, bad
		}
		ok = true
	}
	if !ok {
		return 0, bad
	}
	if n <= 0 {
		return 0, fmt.Errorf("%s: keep must be more than 0, got %s", at, shown(v))
	}
	return n, nil
}

func mediaTypeOK(t string) bool {
	parts := strings.Split(t, "/")
	return len(parts) == 2 && parts[0] != "" && parts[1] != ""
}

func isFileKey(k string) bool {
	for _, f := range fileKeys {
		if f == k {
			return true
		}
	}
	return false
}

// ParseFiles reads a route's `files:`. A mistake is refused, never ignored:
// an ignored limit would take any file. method is the route's, upper case.
func ParseFiles(raw interface{}, at, method string) ([]FileSpec, error) {
	if raw == nil {
		return nil, nil
	}
	items, ok := raw.([]interface{})
	if !ok {
		return nil, fmt.Errorf("%s: files must be a list of the files the route takes", at)
	}
	if len(items) > 0 && method != "POST" && method != "PUT" && method != "PATCH" {
		return nil, fmt.Errorf("%s: only a POST, PUT or PATCH route takes files", at)
	}
	var specs []FileSpec
	for _, item := range items {
		var m map[string]interface{}
		switch it := item.(type) {
		case string:
			m = map[string]interface{}{"name": it}
		case map[string]interface{}:
			m = it
		case map[interface{}]interface{}:
			m = map[string]interface{}{}
			for k, v := range it {
				m[fmt.Sprint(k)] = v
			}
		default:
			return nil, fmt.Errorf("%s: each file is a name, or a map with `name`", at)
		}
		// A map loses the order the blueprint wrote its keys in, so the
		// first unknown key in sorted order is the one named.
		var unknown []string
		for k := range m {
			if !isFileKey(k) {
				unknown = append(unknown, k)
			}
		}
		if len(unknown) > 0 {
			first := unknown[0]
			for _, k := range unknown {
				if k < first {
					first = k
				}
			}
			return nil, fmt.Errorf("%s: unknown key '%s' on a file; a file takes %s", at, first, strings.Join(fileKeys, ", "))
		}
		name, _ := m["name"].(string)
		if strings.TrimSpace(name) == "" {
			return nil, fmt.Errorf("%s: each file needs a `name`, the form field it arrives in", at)
		}
		fileAt := fmt.Sprintf("%s, file '%s'", at, name)
		if strings.HasPrefix(name, "_") || name == "job_id" || name == "client_ip" || name == "client_host" {
			return nil, fmt.Errorf("%s: the engine sets that name in the job's data; name the file another way", fileAt)
		}
		for _, s := range specs {
			if s.Name == name {
				return nil, fmt.Errorf("%s: a route takes each file name once; use `multiple: true` for several", fileAt)
			}
		}
		spec := FileSpec{Name: name, MaxSize: defaultFileMaxSize, Required: true, MaxCount: defaultFileMaxCount, KeepSecs: defaultFileKeepSecs}
		var types []interface{}
		switch t := m["types"].(type) {
		case nil:
		case string:
			types = []interface{}{t}
		case []interface{}:
			types = t
		default:
			types = []interface{}{nil}
		}
		for _, t := range types {
			s, isText := t.(string)
			if !isText || !mediaTypeOK(s) {
				return nil, fmt.Errorf("%s: types must be media types such as image/png or image/*", fileAt)
			}
			spec.Types = append(spec.Types, strings.ToLower(strings.TrimSpace(s)))
		}
		for _, key := range []string{"required", "multiple"} {
			if v, given := m[key]; given {
				if _, isBool := v.(bool); !isBool {
					return nil, fmt.Errorf("%s: %s must be true or false", fileAt, key)
				}
			}
		}
		if r, isBool := m["required"].(bool); isBool {
			spec.Required = r
		}
		spec.Multiple, _ = m["multiple"].(bool)
		if c, given := m["max_count"]; given {
			if !spec.Multiple {
				return nil, fmt.Errorf("%s: max_count needs `multiple: true`", fileAt)
			}
			n, isNumber := number(c)
			if _, isFloat := c.(float64); isFloat && n != math.Trunc(n) {
				isNumber = false
			}
			if !isNumber || n < 1 || n > math.MaxUint32 {
				return nil, fmt.Errorf("%s: max_count must be a whole number, 1 or more", fileAt)
			}
			spec.MaxCount = int(n)
		}
		if v, given := m["max_size"]; given {
			size, err := ParseFileSize(v, fileAt)
			if err != nil {
				return nil, err
			}
			spec.MaxSize = size
		}
		if v, given := m["keep"]; given {
			keep, err := ParseFileKeep(v, fileAt)
			if err != nil {
				return nil, err
			}
			spec.KeepSecs = keep
		}
		specs = append(specs, spec)
	}
	return specs, nil
}

// TypeAllowed says whether a part's declared type is one of types
// (image/png, or image/*). The type is what the client says; the bytes
// aren't checked.
func TypeAllowed(contentType string, types []string) bool {
	if len(types) == 0 {
		return true
	}
	ct := strings.ToLower(strings.TrimSpace(strings.SplitN(contentType, ";", 2)[0]))
	for _, t := range types {
		t = strings.ToLower(strings.TrimSpace(t))
		if t == ct || t == "*/*" || (strings.HasSuffix(t, "/*") && strings.HasPrefix(ct, t[:len(t)-1])) {
			return true
		}
	}
	return false
}
