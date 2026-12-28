package tests

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"net/textproto"
	"os"
	"strings"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/octopus_live"
	"gopkg.in/yaml.v3"
)

const photosBlueprint = `
workflow_name: photos
version: "1.0.0"
api:
  - route: /api/orders/{order_id}/photos
    method: POST
    status_code: 201
    files:
      - name: photo
        max_size: 1KB
        types: [image/png, text/plain]
      - name: extras
        required: false
        multiple: true
        max_count: 2
        max_size: 1KB
    steps:
      - id: attach
        activity: Attach
        is_output: true
  - route: /api/orders/{order_id}/late
    method: POST
    files: [photo]
    steps:
      - id: late
        activity: Late
`

type photosApp struct {
	engine *pkg.OctopusLiveEngine
	router *gin.Engine
	calls  int
}

func newPhotosApp(t *testing.T) *photosApp {
	t.Helper()
	gin.SetMode(gin.TestMode)
	app := &photosApp{engine: pkg.NewOctopusLiveEngine("")}
	app.engine.SetOptions(models.EngineOptions{AllowClientJobIDs: true})
	app.engine.RegisterActivity("Attach", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		app.calls++
		data, err := octopus_live.FileBytes(in["photo"])
		if err != nil {
			return nil, err
		}
		return map[string]interface{}{"photo_text": string(data), "order_id": in["order_id"], "note": in["note"]}, nil
	})
	app.engine.RegisterActivity("Late", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
		app.calls++
		octopus_live.DiscardFile(in["photo"])
		_, err := octopus_live.FileBytes(in["photo"])
		return nil, err
	})
	var bp models.WorkflowBlueprint
	if err := yaml.Unmarshal([]byte(photosBlueprint), &bp); err != nil {
		t.Fatal(err)
	}
	if err := app.engine.RegisterBlueprint(&bp); err != nil {
		t.Fatal(err)
	}
	app.router = gin.New()
	app.engine.MountRoutes(app.router)
	return app
}

type filePart struct{ field, filename, contentType, text string }

func multipartBody(t *testing.T, files []filePart, fields map[string]string) (*bytes.Buffer, string) {
	t.Helper()
	buf := &bytes.Buffer{}
	w := multipart.NewWriter(buf)
	for k, v := range fields {
		_ = w.WriteField(k, v)
	}
	for _, f := range files {
		h := textproto.MIMEHeader{}
		h.Set("Content-Disposition", fmt.Sprintf(`form-data; name="%s"; filename="%s"`, f.field, f.filename))
		h.Set("Content-Type", f.contentType)
		p, err := w.CreatePart(h)
		if err != nil {
			t.Fatal(err)
		}
		_, _ = p.Write([]byte(f.text))
	}
	_ = w.Close()
	return buf, w.FormDataContentType()
}

func (a *photosApp) upload(t *testing.T, path string, files []filePart, fields map[string]string, hdr map[string]string) *httptest.ResponseRecorder {
	t.Helper()
	buf, ct := multipartBody(t, files, fields)
	req := httptest.NewRequest("POST", path, buf)
	req.Header.Set("Content-Type", ct)
	for k, v := range hdr {
		req.Header.Set(k, v)
	}
	w := httptest.NewRecorder()
	a.router.ServeHTTP(w, req)
	return w
}

func (a *photosApp) state(t *testing.T, jobID string) *models.ExecutionState {
	t.Helper()
	st, err := a.engine.GetExecutionState(context.Background(), jobID)
	if err != nil || st == nil {
		t.Fatalf("no job %s: %v", jobID, err)
	}
	return st
}

// D45: the route runs on the form; the data holds each file's descriptor.
func TestD45TheRouteRunsOnTheFormAndTheDataHoldsTheDescriptor(t *testing.T) {
	app := newPhotosApp(t)
	w := app.upload(t, "/api/orders/o-1/photos",
		[]filePart{{"photo", "a.txt", "text/plain", "hello photo"}},
		map[string]string{"note": "first", "order_id": "from-the-form"}, nil)
	if w.Code != http.StatusCreated {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	b := body(t, w)
	// The path value wins over a field of the same name.
	if b["photo_text"] != "hello photo" || b["order_id"] != "o-1" || b["note"] != "first" {
		t.Fatalf("answer: %v", b)
	}
	st := app.state(t, w.Header().Get("X-Job-ID"))
	photo, _ := st.Data["photo"].(map[string]interface{})
	sum := sha256.Sum256([]byte("hello photo"))
	if photo["filename"] != "a.txt" || photo["content_type"] != "text/plain" || fmt.Sprint(photo["size"]) != "11" ||
		photo["sha256"] != hex.EncodeToString(sum[:]) || len(fmt.Sprint(photo["id"])) != 32 {
		t.Fatalf("descriptor: %v", photo)
	}
	if extras, ok := st.Data["extras"].([]interface{}); !ok || len(extras) != 0 {
		t.Fatalf("extras: %#v", st.Data["extras"])
	}
	if ids, _ := st.Data[services.Uploads].([]interface{}); len(ids) != 1 || ids[0] != photo["id"] {
		t.Fatalf("_uploads: %v", st.Data[services.Uploads])
	}

	// Readable until discarded, then gone.
	path, err := octopus_live.FilePath(photo)
	if err != nil {
		t.Fatal(err)
	}
	if fi, err := os.Stat(path); err != nil || fi.Mode().Perm() != 0o600 {
		t.Fatalf("kept file: %v %v", fi, err)
	}
	// A descriptor without the file's hash reads nothing.
	if _, err := octopus_live.FileBytes(map[string]interface{}{"id": photo["id"]}); !octopus_live.IsUploadGone(err) {
		t.Fatalf("an id alone read the file: %v", err)
	}
	octopus_live.DiscardFile(photo)
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("discarded file still there: %v", err)
	}
	_, err = octopus_live.FileBytes(photo)
	var typed *services.OctopusMiddlewareError
	if !errors.As(err, &typed) || typed.Name != octopus_live.UploadGone || typed.Code != 410 || !strings.Contains(typed.Message, "a.txt") {
		t.Fatalf("gone: %v", err)
	}
}

// D45: a step that reads a file that isn't kept fails with 410, once.
func TestD45AGoneFileFailsTheStepWith410(t *testing.T) {
	app := newPhotosApp(t)
	w := app.upload(t, "/api/orders/o-1/late", []filePart{{"photo", "a.png", "image/png", "png"}}, nil, nil)
	if w.Code != http.StatusGone || body(t, w)["error"] != "UploadGone" {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	if app.calls != 1 {
		t.Fatalf("an UploadGone was retried: %d calls", app.calls)
	}
}

// D45: an upload the route can't take is refused before a job, and keeps nothing.
func TestD45AnUploadTheRouteCantTakeIsRefusedBeforeAJob(t *testing.T) {
	app := newPhotosApp(t)
	before := services.KeptUploads()
	for _, tc := range []struct {
		name   string
		files  []filePart
		fields map[string]string
		code   int
		error  string
		detail string
	}{
		{"gif", []filePart{{"photo", "a.gif", "image/gif", "GIF89a"}}, nil, 415, "UnsupportedMediaTypeException", "File 'photo' is image/gif; this route takes image/png, text/plain."},
		{"missing", []filePart{{"extras", "b.txt", "text/plain", "x"}}, nil, 400, "MissingFileException", "Missing required file 'photo'."},
		{"big", []filePart{{"photo", "a.txt", "text/plain", strings.Repeat("x", 1025)}}, nil, 413, "PayloadTooLargeException", "File 'photo' is larger than 1024 bytes."},
		{"many", []filePart{{"photo", "a.txt", "text/plain", "x"}, {"extras", "1", "text/plain", "1"}, {"extras", "2", "text/plain", "2"}, {"extras", "3", "text/plain", "3"}}, nil, 400, "BadRequestException", "Too many files named 'extras': at most 2."},
		{"unnamed", []filePart{{"photo", "a.txt", "text/plain", "x"}, {"other", "o", "text/plain", "o"}}, nil, 400, "BadRequestException", "This route takes no file named 'other'."},
		{"text", nil, map[string]string{"photo": "not a file"}, 400, "BadRequestException", "'photo' must be a file."},
	} {
		w := app.upload(t, "/api/orders/o-1/photos", tc.files, tc.fields, nil)
		b := body(t, w)
		if w.Code != tc.code || b["error"] != tc.error || b["detail"] != tc.detail || fmt.Sprint(b["status_code"]) != fmt.Sprint(tc.code) || w.Header().Get("X-Job-ID") != "" {
			t.Errorf("%s: %d %v", tc.name, w.Code, b)
		}
	}
	// A JSON body, and a body over what the files allow.
	w := do(app.router, "POST", "/api/orders/o-1/photos", `{"photo":"x"}`, "", nil)
	if w.Code != 415 || body(t, w)["detail"] != "This route takes multipart/form-data." {
		t.Errorf("json: %d %s", w.Code, w.Body.String())
	}
	limit := models.BodyCap([]models.FileSpec{{MaxSize: 1024}, {MaxSize: 1024, Multiple: true, MaxCount: 2}})
	req := httptest.NewRequest("POST", "/api/orders/o-1/photos", bytes.NewReader(make([]byte, limit+1)))
	req.Header.Set("Content-Type", "multipart/form-data; boundary=x")
	big := httptest.NewRecorder()
	app.router.ServeHTTP(big, req)
	if big.Code != 413 || body(t, big)["detail"] != fmt.Sprintf("The body is larger than this route's files allow (%d bytes).", limit) {
		t.Errorf("big body: %d %s", big.Code, big.Body.String())
	}
	if app.calls != 0 || services.KeptUploads() != before {
		t.Fatalf("a refused upload ran or kept files: %d calls, %d kept", app.calls, services.KeptUploads()-before)
	}
}

// D44, D45: a retried upload replays; a different one under the same ID is
// 422; neither keeps its files.
func TestD45ARetriedUploadReplaysAndKeepsOnlyTheFirstFiles(t *testing.T) {
	app := newPhotosApp(t)
	id := map[string]string{"X-Job-ID": "files-d45"}
	photo := []filePart{{"photo", "a.txt", "text/plain", "hello photo"}}
	if w := app.upload(t, "/api/orders/o-1/photos", photo, nil, id); w.Code != http.StatusCreated {
		t.Fatalf("first: %d %s", w.Code, w.Body.String())
	}
	kept := services.KeptUploads()
	again := app.upload(t, "/api/orders/o-1/photos", photo, nil, id)
	if again.Code != http.StatusCreated || body(t, again)["photo_text"] != "hello photo" || app.calls != 1 {
		t.Fatalf("replay: %d %s (%d calls)", again.Code, again.Body.String(), app.calls)
	}
	other := app.upload(t, "/api/orders/o-1/photos", []filePart{{"photo", "a.txt", "text/plain", "other photo"}}, nil, id)
	if other.Code != http.StatusUnprocessableEntity || body(t, other)["error"] != "JobIdReused" {
		t.Fatalf("other: %d %s", other.Code, other.Body.String())
	}
	if services.KeptUploads() != kept {
		t.Fatalf("a repeat kept its files: %d more", services.KeptUploads()-kept)
	}
	first, _ := app.state(t, "files-d45").Data["photo"].(map[string]interface{})
	if data, err := octopus_live.FileBytes(first); err != nil || string(data) != "hello photo" {
		t.Fatalf("the first job's file: %q %v", data, err)
	}

	// The form's job_id names the job when no header is sent.
	byForm := app.upload(t, "/api/orders/o-1/photos", photo, map[string]string{"job_id": "files-d45-form"}, nil)
	if byForm.Code != http.StatusCreated || byForm.Header().Get("X-Job-ID") != "files-d45-form" {
		t.Fatalf("form job_id: %d %q", byForm.Code, byForm.Header().Get("X-Job-ID"))
	}
}

// D44: a client can't list uploads.
func TestD45AClientCantListUploads(t *testing.T) {
	app := newPhotosApp(t)
	w := app.upload(t, "/api/orders/o-1/photos", []filePart{{"photo", "a.txt", "text/plain", "x"}}, map[string]string{"_uploads": "forged"}, nil)
	if w.Code != http.StatusCreated {
		t.Fatalf("got %d: %s", w.Code, w.Body.String())
	}
	ids, _ := app.state(t, w.Header().Get("X-Job-ID")).Data[services.Uploads].([]interface{})
	if len(ids) != 1 || ids[0] == "forged" {
		t.Fatalf("_uploads: %v", ids)
	}
}

// D44: the fingerprint counts a listed upload without its id.
func TestD45TheFingerprintCountsAnUploadWithoutItsID(t *testing.T) {
	sent := func(id string) map[string]interface{} {
		d := map[string]interface{}{"id": id, "filename": "a.txt", "content_type": "text/plain", "size": 1, "sha256": "ab"}
		return map[string]interface{}{"photo": d, "extras": []interface{}{d}, services.Uploads: []interface{}{id}}
	}
	if services.RequestOrigin(sent("one"))["sha256"] != services.RequestOrigin(sent("two"))["sha256"] {
		t.Fatal("a new upload id changed the fingerprint")
	}
	unlisted := sent("one")
	unlisted[services.Uploads] = []interface{}{}
	if services.RequestOrigin(unlisted)["sha256"] == services.RequestOrigin(sent("one"))["sha256"] {
		t.Fatal("an id the engine didn't give was left out")
	}
}

// D45: the API docs show the route's form.
func TestD45OpenAPIShowsTheForm(t *testing.T) {
	app := newPhotosApp(t)
	w := do(app.router, "GET", "/openapi.json", "", "127.0.0.1:40000", nil)
	var doc map[string]interface{}
	if err := json.Unmarshal(w.Body.Bytes(), &doc); err != nil {
		t.Fatalf("%d %s", w.Code, w.Body.String())
	}
	post := doc["paths"].(map[string]interface{})["/api/orders/{order_id}/photos"].(map[string]interface{})["post"].(map[string]interface{})
	media := post["requestBody"].(map[string]interface{})["content"].(map[string]interface{})["multipart/form-data"].(map[string]interface{})
	props := media["schema"].(map[string]interface{})["properties"].(map[string]interface{})
	photo := props["photo"].(map[string]interface{})
	extras := props["extras"].(map[string]interface{})
	if photo["format"] != "binary" || photo["description"] != "Takes image/png or text/plain, up to 1 KB." ||
		extras["type"] != "array" || extras["description"] != "Takes up to 2 files: any type, up to 1 KB each." {
		t.Fatalf("form: %v", props)
	}
	if enc := media["encoding"].(map[string]interface{})["photo"].(map[string]interface{}); enc["contentType"] != "image/png, text/plain" {
		t.Fatalf("encoding: %v", enc)
	}
}

// D43, D45: a mistake in files fails the load, with Python's and the core's message.
func TestD45AMistakeInFilesFailsTheLoad(t *testing.T) {
	at := `blueprint "bad": route POST /up`
	for _, tc := range []struct{ files, message string }{
		{`[{name: a, size: 1}]`, at + ": unknown key 'size' on a file; a file takes name, max_size, types, required, multiple, max_count, keep"},
		{`[{name: a, max_size: lots}]`, at + ", file 'a': max_size must be bytes or a size such as 5MB, got 'lots'"},
		{`[{name: a, max_size: 0}]`, at + ", file 'a': max_size must be more than 0, got 0"},
		{`[{name: a, keep: 2d}]`, at + ", file 'a': keep must be seconds or a time such as 30m, got '2d'"},
		{`[{name: a, max_count: 3}]`, at + ", file 'a': max_count needs `multiple: true`"},
		{`[{name: a, multiple: true, max_count: 0}]`, at + ", file 'a': max_count must be a whole number, 1 or more"},
		{`[a, a]`, at + ", file 'a': a route takes each file name once; use `multiple: true` for several"},
		{`[_a]`, at + ", file '_a': the engine sets that name in the job's data; name the file another way"},
		{`[job_id]`, at + ", file 'job_id': the engine sets that name in the job's data; name the file another way"},
		{`[{name: a, types: [png]}]`, at + ", file 'a': types must be media types such as image/png or image/*"},
		{`[{name: a, required: "yes"}]`, at + ", file 'a': required must be true or false"},
		{`[{max_size: 1KB}]`, at + ": each file needs a `name`, the form field it arrives in"},
		{`photo`, at + ": files must be a list of the files the route takes"},
		{`[3]`, at + ": each file is a name, or a map with `name`"},
	} {
		src := fmt.Sprintf("workflow_name: bad\napi:\n  - route: /up\n    method: POST\n    files: %s\n    steps: [{id: s, activity: A}]\n", tc.files)
		var bp models.WorkflowBlueprint
		if err := yaml.Unmarshal([]byte(src), &bp); err != nil {
			t.Fatal(err)
		}
		err := pkg.NewOctopusLiveEngine("").RegisterBlueprint(&bp)
		if err == nil || err.Error() != tc.message {
			t.Errorf("%s:\n got  %v\n want %s", tc.files, err, tc.message)
		}
	}
	get := "workflow_name: bad\napi:\n  - route: /up\n    method: GET\n    files: [a]\n    steps: [{id: s, activity: A}]\n"
	var bp models.WorkflowBlueprint
	_ = yaml.Unmarshal([]byte(get), &bp)
	if err := pkg.NewOctopusLiveEngine("").RegisterBlueprint(&bp); err == nil || err.Error() != `blueprint "bad": route GET /up: only a POST, PUT or PATCH route takes files` {
		t.Errorf("GET: %v", err)
	}
}

// D45: sizes and times as the blueprint says them.
func TestD45SizesAndTimes(t *testing.T) {
	for in, want := range map[interface{}]int64{"5MB": 5 << 20, "1.5 KB": 1536, "2KiB": 2048, "1GB": 1 << 30, 700: 700, "12": 12, "3b": 3} {
		if got, err := models.ParseFileSize(in, "x"); err != nil || got != want {
			t.Errorf("max_size %v: %d %v", in, got, err)
		}
	}
	for in, want := range map[interface{}]float64{"30m": 1800, "2h": 7200, "45s": 45, 90: 90, "1.5": 1.5} {
		if got, err := models.ParseFileKeep(in, "x"); err != nil || got != want {
			t.Errorf("keep %v: %v %v", in, got, err)
		}
	}
	for n, want := range map[int64]string{5 << 20: "5 MB", 512 << 10: "512 KB", 1500: "1500 bytes", 1 << 30: "1 GB"} {
		if got := models.ReadableSize(n); got != want {
			t.Errorf("%d: %s", n, got)
		}
	}
}
