package services

import (
	"bytes"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"mime"
	"mime/multipart"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

// Uploads is the data key listing the ids of the files a request uploaded
// (D44): the engine sets it, a client can't, and the fingerprint counts a
// listed descriptor without its id.
const Uploads = "_uploads"

// UploadGone names the error of a step that reads a file that isn't kept
// any more (D43, D45): its `keep` ran out, it was discarded, or it was
// uploaded to another process. A 410, so it isn't retried; the name is
// Python's and the core's, so an `exceptions` entry naming UploadGone (or
// LookupError, its base) matches on every SDK.
const UploadGone = "UploadGone"

// NewUploadGone is the UploadGone error for the file named filename.
func NewUploadGone(filename string) *OctopusMiddlewareError {
	return &OctopusMiddlewareError{
		Name:    UploadGone,
		Code:    http.StatusGone,
		Message: fmt.Sprintf("the uploaded file '%s' isn't kept any more: its `keep` ran out, the engine closed, it was discarded, or it was uploaded to another process", filename),
		Details: map[string]interface{}{},
		Cause:   &OctopusMiddlewareError{Name: "LookupError", Code: http.StatusGone, Message: "LookupError", Details: map[string]interface{}{}},
	}
}

// IsUploadGone says whether err is an UploadGone error.
func IsUploadGone(err error) bool {
	var e *OctopusMiddlewareError
	return errors.As(err, &e) && e.Name == UploadGone
}

type uploadEntry struct {
	path    string
	sha256  string
	expires time.Time
}

// uploadStore holds the uploads of every engine in this process, by id.
type uploadStore struct {
	mu      sync.Mutex
	dir     string
	entries map[string]uploadEntry
}

var uploads = &uploadStore{entries: map[string]uploadEntry{}}

func randomHex(n int) string {
	b := make([]byte, n)
	if _, err := rand.Read(b); err != nil {
		panic(err) // crypto/rand doesn't fail on supported platforms
	}
	return hex.EncodeToString(b)
}

// sweep drops the files whose keep ran out. The caller holds mu.
func (s *uploadStore) sweep() {
	now := time.Now()
	for id, e := range s.entries {
		if !now.Before(e.expires) {
			_ = os.Remove(e.path)
			delete(s.entries, id)
		}
	}
}

// directory is the private directory, made on first use: only this user can
// list it. The caller holds mu.
func (s *uploadStore) directory() (string, error) {
	if s.dir != "" {
		if fi, err := os.Stat(s.dir); err == nil && fi.IsDir() {
			return s.dir, nil
		}
	}
	dir, err := os.MkdirTemp("", "octopus-uploads-")
	if err != nil {
		return "", err
	}
	if err := os.Chmod(dir, 0o700); err != nil {
		return "", err
	}
	s.dir = dir
	return dir, nil
}

// saveUpload keeps a file's bytes for keepSecs and returns its descriptor.
func saveUpload(data []byte, filename, contentType string, keepSecs float64) (map[string]interface{}, error) {
	id := randomHex(16)
	uploads.mu.Lock()
	uploads.sweep()
	dir, err := uploads.directory()
	uploads.mu.Unlock()
	if err != nil {
		return nil, fmt.Errorf("can't keep the upload: %w", err)
	}
	path := filepath.Join(dir, id)
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err == nil {
		_, err = f.Write(data)
		if cerr := f.Close(); err == nil {
			err = cerr
		}
	}
	if err != nil {
		_ = os.Remove(path)
		return nil, fmt.Errorf("can't keep the upload: %w", err)
	}
	sum := sha256.Sum256(data)
	sha := hex.EncodeToString(sum[:])
	keep := time.Duration(keepSecs * float64(time.Second))
	if keepSecs <= 0 || keepSecs > 365*24*3600 {
		keep = 365 * 24 * time.Hour
	}
	uploads.mu.Lock()
	uploads.entries[id] = uploadEntry{path: path, sha256: sha, expires: time.Now().Add(keep)}
	uploads.mu.Unlock()
	return map[string]interface{}{
		"id": id, "filename": filename, "content_type": contentType, "size": len(data), "sha256": sha,
	}, nil
}

func descriptorFields(descriptor interface{}) (id, sha, filename string) {
	get := func(k string) string {
		switch d := descriptor.(type) {
		case map[string]interface{}:
			s, _ := d[k].(string)
			return s
		case map[string]string:
			return d[k]
		}
		return ""
	}
	return get("id"), get("sha256"), get("filename")
}

func isUploadID(id string) bool {
	if len(id) != 32 {
		return false
	}
	for _, c := range id {
		if !(c >= '0' && c <= '9' || c >= 'a' && c <= 'f') {
			return false
		}
	}
	return true
}

// FilePath is where the file a descriptor names is kept. The descriptor
// must carry the file's sha256 as well as its id, so one made up from an id
// alone reads nothing. A file that isn't kept any more is an UploadGone
// error (IsUploadGone).
func FilePath(descriptor interface{}) (string, error) {
	id, sha, filename := descriptorFields(descriptor)
	uploads.mu.Lock()
	defer uploads.mu.Unlock()
	uploads.sweep()
	e, ok := uploads.entries[id]
	if !ok || !isUploadID(id) || sha == "" || subtle.ConstantTimeCompare([]byte(sha), []byte(e.sha256)) != 1 {
		return "", NewUploadGone(filename)
	}
	return e.path, nil
}

// FileBytes are the bytes of the file a descriptor names (see FilePath).
func FileBytes(descriptor interface{}) ([]byte, error) {
	path, err := FilePath(descriptor)
	if err != nil {
		return nil, err
	}
	data, err := os.ReadFile(path)
	if err != nil {
		_, _, filename := descriptorFields(descriptor)
		return nil, NewUploadGone(filename)
	}
	return data, nil
}

// DiscardFile lets go of a file now, instead of when its keep runs out. A
// file that's gone already is no error.
func DiscardFile(descriptor interface{}) {
	id, _, _ := descriptorFields(descriptor)
	uploads.mu.Lock()
	defer uploads.mu.Unlock()
	if e, ok := uploads.entries[id]; ok {
		_ = os.Remove(e.path)
		delete(uploads.entries, id)
	}
}

// KeptUploads is how many files are kept, for tests.
func KeptUploads() int {
	uploads.mu.Lock()
	defer uploads.mu.Unlock()
	return len(uploads.entries)
}

// Upload is a request's form, its files kept: the text fields, and each
// file's descriptor (a list for `multiple`, nil or an empty list for an
// optional file left out) under its name.
type Upload struct {
	Fields map[string]interface{}
	Files  map[string]interface{}
	// Descriptors are every descriptor, in the order the files were kept.
	Descriptors []map[string]interface{}
}

// UploadRefusal is an upload a route can't take, answered before a job
// starts.
type UploadRefusal struct {
	Status int
	Error  string
	Detail string
}

// TooLargeBody is the refusal of a body over models.BodyCap, for a host that
// checks Content-Length before it reads the body.
func TooLargeBody(limit int64) *UploadRefusal {
	return &UploadRefusal{413, "PayloadTooLargeException", fmt.Sprintf("The body is larger than this route's files allow (%d bytes).", limit)}
}

type formPart struct {
	name        string
	filename    string
	isFile      bool
	contentType string
	data        []byte
}

var errMalformed = errors.New("malformed multipart/form-data body")

// readParts reads a multipart/form-data body. A part's filename is the one
// the client sent, without the path stripped.
func readParts(body []byte, boundary string) ([]formPart, error) {
	r := multipart.NewReader(bytes.NewReader(body), boundary)
	var parts []formPart
	for {
		p, err := r.NextRawPart()
		if err == io.EOF {
			return parts, nil
		}
		if err != nil {
			return nil, errMalformed
		}
		disposition, params, err := mime.ParseMediaType(p.Header.Get("Content-Disposition"))
		if err != nil || disposition != "form-data" {
			return nil, errMalformed
		}
		name, hasName := params["name"]
		if !hasName {
			return nil, errMalformed
		}
		filename, isFile := params["filename"]
		data, err := io.ReadAll(p)
		if err != nil {
			return nil, errMalformed
		}
		parts = append(parts, formPart{name: name, filename: filename, isFile: isFile,
			contentType: strings.TrimSpace(p.Header.Get("Content-Type")), data: data})
	}
}

// TakeUpload checks a request's body against the route's files, keeps each
// file and returns the form. A refusal keeps nothing.
func TakeUpload(files []models.FileSpec, contentType string, body []byte) (*Upload, *UploadRefusal) {
	mediaType, params, err := mime.ParseMediaType(contentType)
	if !strings.HasPrefix(strings.ToLower(strings.TrimSpace(contentType)), "multipart/form-data") {
		return nil, &UploadRefusal{415, "UnsupportedMediaTypeException", "This route takes multipart/form-data."}
	}
	if limit := models.BodyCap(files); int64(len(body)) > limit {
		return nil, TooLargeBody(limit)
	}
	malformed := &UploadRefusal{400, "BadRequestException", "Malformed multipart/form-data body."}
	if err != nil || mediaType != "multipart/form-data" || params["boundary"] == "" {
		return nil, malformed
	}
	parts, err := readParts(body, params["boundary"])
	if err != nil {
		return nil, malformed
	}

	spec := func(name string) *models.FileSpec {
		for i := range files {
			if files[i].Name == name {
				return &files[i]
			}
		}
		return nil
	}
	up := &Upload{Fields: map[string]interface{}{}, Files: map[string]interface{}{}}
	byName := map[string][]formPart{}
	for _, p := range parts {
		s := spec(p.name)
		switch {
		case p.isFile && s == nil:
			return nil, &UploadRefusal{400, "BadRequestException", fmt.Sprintf("This route takes no file named '%s'.", p.name)}
		case p.isFile:
			byName[s.Name] = append(byName[s.Name], p)
		case s != nil:
			return nil, &UploadRefusal{400, "BadRequestException", fmt.Sprintf("'%s' must be a file.", p.name)}
		default:
			up.Fields[p.name] = strings.ToValidUTF8(string(p.data), "\uFFFD")
		}
	}

	refuse := func(r *UploadRefusal) (*Upload, *UploadRefusal) {
		for _, d := range up.Descriptors {
			DiscardFile(d)
		}
		return nil, r
	}
	for _, s := range files {
		got := byName[s.Name]
		if len(got) == 0 {
			if s.Required {
				return refuse(&UploadRefusal{400, "MissingFileException", fmt.Sprintf("Missing required file '%s'.", s.Name)})
			}
			if s.Multiple {
				up.Files[s.Name] = []interface{}{}
			} else {
				up.Files[s.Name] = nil
			}
			continue
		}
		limit := 1
		if s.Multiple {
			limit = s.MaxCount
		}
		if len(got) > limit {
			return refuse(&UploadRefusal{400, "BadRequestException", fmt.Sprintf("Too many files named '%s': at most %d.", s.Name, limit)})
		}
		var kept []interface{}
		for _, p := range got {
			partType := p.contentType
			if partType == "" {
				partType = "application/octet-stream"
			}
			if !models.TypeAllowed(partType, s.Types) {
				return refuse(&UploadRefusal{415, "UnsupportedMediaTypeException",
					fmt.Sprintf("File '%s' is %s; this route takes %s.", s.Name, partType, strings.Join(s.Types, ", "))})
			}
			if int64(len(p.data)) > s.MaxSize {
				return refuse(&UploadRefusal{413, "PayloadTooLargeException", fmt.Sprintf("File '%s' is larger than %d bytes.", s.Name, s.MaxSize)})
			}
			d, err := saveUpload(p.data, p.filename, partType, s.KeepSecs)
			if err != nil {
				return refuse(&UploadRefusal{500, "InternalServerError", err.Error()})
			}
			up.Descriptors = append(up.Descriptors, d)
			kept = append(kept, d)
		}
		if s.Multiple {
			up.Files[s.Name] = kept
		} else {
			up.Files[s.Name] = kept[len(kept)-1]
		}
	}
	return up, nil
}

// UploadIDs are the ids of a request's files, as the data lists them.
func UploadIDs(descriptors []map[string]interface{}) []interface{} {
	ids := make([]interface{}, 0, len(descriptors))
	for _, d := range descriptors {
		ids = append(ids, d["id"])
	}
	return ids
}

// DiscardUnkept lets go of a request's files unless the job jobID lists
// them (D44): a repeat replays the first job, and a refused or unsaved one
// keeps nothing.
func DiscardUnkept(state *models.ExecutionState, descriptors []map[string]interface{}) {
	if state != nil && state.Data != nil && sameJSON(state.Data[Uploads], UploadIDs(descriptors)) {
		return
	}
	for _, d := range descriptors {
		DiscardFile(d)
	}
}
