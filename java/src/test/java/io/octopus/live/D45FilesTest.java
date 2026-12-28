package io.octopus.live;

import com.fasterxml.jackson.databind.ObjectMapper;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.uploads.FileSpec;
import io.octopus.live.uploads.UploadGone;
import io.octopus.live.uploads.UploadedFiles;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.io.ByteArrayOutputStream;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.attribute.PosixFilePermissions;
import java.security.MessageDigest;
import java.util.HashMap;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.jupiter.api.Assertions.*;

/** D45: a route with {@code files:} takes multipart/form-data on Java, as in Python (D43), with D44's retries. */
public class D45FilesTest {
    private static final ObjectMapper JSON = new ObjectMapper();
    private static final String BLUEPRINT = """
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
        """;

    private final HttpClient http = HttpClient.newHttpClient();
    private final AtomicInteger calls = new AtomicInteger();
    private LiveEngine engine;
    private String base;

    @TempDir
    Path tmp;

    @BeforeEach
    void start() throws Exception {
        engine = new LiveEngine();
        engine.registerActivity("Attach", in -> {
            calls.incrementAndGet();
            String text = new String(UploadedFiles.fileBytes(in.get("photo")), StandardCharsets.UTF_8);
            Map<String, Object> out = new HashMap<>();
            out.put("photo_text", text);
            out.put("order_id", in.get("order_id"));
            out.put("note", in.get("note"));
            return out;
        });
        engine.registerActivity("Late", in -> {
            calls.incrementAndGet();
            UploadedFiles.discardFile(in.get("photo"));
            UploadedFiles.fileBytes(in.get("photo"));
            return new HashMap<>();
        });
        Files.writeString(tmp.resolve("photos.yaml"), BLUEPRINT);
        engine.loadBlueprintsFromDirectory(tmp.toString());
        engine.startServer(0);
        base = "http://127.0.0.1:" + engine.getServerPort();
    }

    @AfterEach
    void stop() {
        engine.stopServer();
    }

    private record FilePart(String field, String filename, String type, String text) {}

    private static final String BOUNDARY = "d45-boundary";

    private static byte[] form(List<FilePart> files, Map<String, String> fields) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        StringBuilder sb = new StringBuilder();
        fields.forEach((k, v) -> sb.append("--").append(BOUNDARY).append("\r\n")
                .append("Content-Disposition: form-data; name=\"").append(k).append("\"\r\n\r\n").append(v).append("\r\n"));
        for (FilePart f : files) {
            sb.append("--").append(BOUNDARY).append("\r\n")
                    .append("Content-Disposition: form-data; name=\"").append(f.field()).append("\"; filename=\"").append(f.filename()).append("\"\r\n")
                    .append("Content-Type: ").append(f.type()).append("\r\n\r\n").append(f.text()).append("\r\n");
        }
        sb.append("--").append(BOUNDARY).append("--\r\n");
        out.writeBytes(sb.toString().getBytes(StandardCharsets.UTF_8));
        return out.toByteArray();
    }

    private HttpResponse<String> send(String path, byte[] body, String contentType, Map<String, String> headers) throws Exception {
        HttpRequest.Builder b = HttpRequest.newBuilder(URI.create(base + path))
                .header("Content-Type", contentType)
                .POST(HttpRequest.BodyPublishers.ofByteArray(body));
        headers.forEach(b::header);
        return http.send(b.build(), HttpResponse.BodyHandlers.ofString());
    }

    private HttpResponse<String> upload(String path, List<FilePart> files, Map<String, String> fields, Map<String, String> headers) throws Exception {
        return send(path, form(files, fields), "multipart/form-data; boundary=" + BOUNDARY, headers);
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> body(HttpResponse<String> r) throws Exception {
        return JSON.readValue(r.body(), Map.class);
    }

    private ExecutionState state(HttpResponse<String> r) throws Exception {
        String jobId = r.headers().firstValue("X-Job-ID").orElseThrow();
        return engine.getWorkflowUseCase().getExecutionState(jobId);
    }

    @Test
    @SuppressWarnings("unchecked")
    public void theRouteRunsOnTheFormAndTheDataHoldsTheDescriptor() throws Exception {
        Map<String, String> fields = new LinkedHashMap<>();
        fields.put("note", "first");
        fields.put("order_id", "from-the-form");
        HttpResponse<String> r = upload("/api/orders/o-1/photos", List.of(new FilePart("photo", "a.txt", "text/plain", "hello photo")), fields, Map.of());
        assertEquals(201, r.statusCode(), r.body());
        Map<String, Object> b = body(r);
        assertEquals("hello photo", b.get("photo_text"));
        assertEquals("o-1", b.get("order_id"), "the path value wins over a field");
        assertEquals("first", b.get("note"));

        ExecutionState st = state(r);
        Map<String, Object> photo = (Map<String, Object>) st.getData().get("photo");
        String sha = HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest("hello photo".getBytes(StandardCharsets.UTF_8)));
        assertEquals("a.txt", photo.get("filename"));
        assertEquals("text/plain", photo.get("content_type"));
        assertEquals(11, ((Number) photo.get("size")).intValue());
        assertEquals(sha, photo.get("sha256"));
        assertEquals(32, ((String) photo.get("id")).length());
        assertEquals(List.of(), st.getData().get("extras"));
        assertEquals(List.of(photo.get("id")), st.getData().get("_uploads"));

        Path path = UploadedFiles.filePath(photo);
        assertEquals("rw-------", PosixFilePermissions.toString(Files.getPosixFilePermissions(path)));
        assertThrows(UploadGone.class, () -> UploadedFiles.fileBytes(Map.of("id", photo.get("id"))), "an id alone reads nothing");
        UploadedFiles.discardFile(photo);
        assertFalse(Files.exists(path));
        UploadGone gone = assertThrows(UploadGone.class, () -> UploadedFiles.fileBytes(photo));
        assertEquals(410, gone.getStatusCode());
        assertEquals("UploadGone", gone.getErrorName());
        assertTrue(gone.getMessage().contains("a.txt"));
    }

    @Test
    public void aGoneFileFailsTheStepWith410Once() throws Exception {
        HttpResponse<String> r = upload("/api/orders/o-1/late", List.of(new FilePart("photo", "a.png", "image/png", "png")), Map.of(), Map.of());
        assertEquals(410, r.statusCode(), r.body());
        assertEquals("UploadGone", body(r).get("error"));
        assertEquals(1, calls.get(), "an UploadGone was retried");
    }

    @Test
    public void anUploadTheRouteCantTakeIsRefusedBeforeAJob() throws Exception {
        int before = UploadedFiles.kept();
        record Case(List<FilePart> files, Map<String, String> fields, int code, String error, String detail) {}
        List<Case> cases = List.of(
            new Case(List.of(new FilePart("photo", "a.gif", "image/gif", "GIF89a")), Map.of(), 415, "UnsupportedMediaTypeException",
                "File 'photo' is image/gif; this route takes image/png, text/plain."),
            new Case(List.of(new FilePart("extras", "b.txt", "text/plain", "x")), Map.of(), 400, "MissingFileException", "Missing required file 'photo'."),
            new Case(List.of(new FilePart("photo", "a.txt", "text/plain", "x".repeat(1025))), Map.of(), 413, "PayloadTooLargeException",
                "File 'photo' is larger than 1024 bytes."),
            new Case(List.of(new FilePart("photo", "a.txt", "text/plain", "x"), new FilePart("extras", "1", "text/plain", "1"),
                new FilePart("extras", "2", "text/plain", "2"), new FilePart("extras", "3", "text/plain", "3")), Map.of(), 400,
                "BadRequestException", "Too many files named 'extras': at most 2."),
            new Case(List.of(new FilePart("photo", "a.txt", "text/plain", "x"), new FilePart("other", "o", "text/plain", "o")), Map.of(), 400,
                "BadRequestException", "This route takes no file named 'other'."),
            new Case(List.of(), Map.of("photo", "not a file"), 400, "BadRequestException", "'photo' must be a file."));
        for (Case c : cases) {
            HttpResponse<String> r = upload("/api/orders/o-1/photos", c.files(), c.fields(), Map.of());
            Map<String, Object> b = body(r);
            assertEquals(c.code(), r.statusCode(), r.body());
            assertEquals(c.error(), b.get("error"));
            assertEquals(c.detail(), b.get("detail"));
            assertEquals(c.code(), b.get("status_code"));
            assertTrue(r.headers().firstValue("X-Job-ID").isEmpty());
        }
        HttpResponse<String> json = send("/api/orders/o-1/photos", "{\"photo\":\"x\"}".getBytes(StandardCharsets.UTF_8), "application/json", Map.of());
        assertEquals(415, json.statusCode());
        assertEquals("This route takes multipart/form-data.", body(json).get("detail"));
        long cap = 3 * 1024 + 1024 * 1024;
        HttpResponse<String> big = send("/api/orders/o-1/photos", new byte[(int) cap + 1], "multipart/form-data; boundary=x", Map.of());
        assertEquals(413, big.statusCode());
        assertEquals("The body is larger than this route's files allow (" + cap + " bytes).", body(big).get("detail"));
        assertEquals(0, calls.get());
        assertEquals(before, UploadedFiles.kept(), "a refused upload kept files");
    }

    @Test
    @SuppressWarnings("unchecked")
    public void aRetriedUploadReplaysAndKeepsOnlyTheFirstFiles() throws Exception {
        Map<String, String> id = Map.of("X-Job-ID", "files-d45");
        List<FilePart> photo = List.of(new FilePart("photo", "a.txt", "text/plain", "hello photo"));
        HttpResponse<String> first = upload("/api/orders/o-1/photos", photo, Map.of(), id);
        assertEquals(201, first.statusCode(), first.body());
        int kept = UploadedFiles.kept();
        HttpResponse<String> again = upload("/api/orders/o-1/photos", photo, Map.of(), id);
        assertEquals(201, again.statusCode(), again.body());
        assertEquals("hello photo", body(again).get("photo_text"));
        assertEquals(1, calls.get());
        HttpResponse<String> other = upload("/api/orders/o-1/photos", List.of(new FilePart("photo", "a.txt", "text/plain", "other photo")), Map.of(), id);
        assertEquals(422, other.statusCode(), other.body());
        assertEquals("JobIdReused", body(other).get("error"));
        assertEquals(kept, UploadedFiles.kept(), "a repeat kept its files");
        Map<String, Object> firstPhoto = (Map<String, Object>) state(first).getData().get("photo");
        assertEquals("hello photo", new String(UploadedFiles.fileBytes(firstPhoto), StandardCharsets.UTF_8));

        HttpResponse<String> byForm = upload("/api/orders/o-1/photos", photo, Map.of("job_id", "files-d45-form"), Map.of());
        assertEquals(201, byForm.statusCode(), byForm.body());
        assertEquals("files-d45-form", byForm.headers().firstValue("X-Job-ID").orElse(null));
    }

    @Test
    public void aClientCantListUploads() throws Exception {
        HttpResponse<String> r = upload("/api/orders/o-1/photos", List.of(new FilePart("photo", "a.txt", "text/plain", "x")),
                Map.of("_uploads", "forged"), Map.of());
        assertEquals(201, r.statusCode(), r.body());
        List<?> ids = (List<?>) state(r).getData().get("_uploads");
        assertEquals(1, ids.size());
        assertNotEquals("forged", ids.get(0));
    }

    @Test
    @SuppressWarnings("unchecked")
    public void openApiShowsTheForm() throws Exception {
        HttpResponse<String> r = http.send(HttpRequest.newBuilder(URI.create(base + "/openapi.json")).build(), HttpResponse.BodyHandlers.ofString());
        Map<String, Object> doc = JSON.readValue(r.body(), Map.class);
        Map<String, Object> post = (Map<String, Object>) ((Map<String, Object>) ((Map<String, Object>) doc.get("paths"))
                .get("/api/orders/{order_id}/photos")).get("post");
        Map<String, Object> media = (Map<String, Object>) ((Map<String, Object>) ((Map<String, Object>) post.get("requestBody"))
                .get("content")).get("multipart/form-data");
        Map<String, Object> props = (Map<String, Object>) ((Map<String, Object>) media.get("schema")).get("properties");
        Map<String, Object> photo = (Map<String, Object>) props.get("photo");
        Map<String, Object> extras = (Map<String, Object>) props.get("extras");
        assertEquals("binary", photo.get("format"));
        assertEquals("Takes image/png or text/plain, up to 1 KB.", photo.get("description"));
        assertEquals("array", extras.get("type"));
        assertEquals("Takes up to 2 files: any type, up to 1 KB each.", extras.get("description"));
        assertEquals("image/png, text/plain", ((Map<String, Object>) ((Map<String, Object>) media.get("encoding")).get("photo")).get("contentType"));
    }

    @Test
    public void aMistakeInFilesFailsTheLoad() throws Exception {
        String at = "blueprint \"bad\": route POST /up";
        Map<String, String> cases = new LinkedHashMap<>();
        cases.put("[{name: a, size: 1}]", at + ": unknown key 'size' on a file; a file takes name, max_size, types, required, multiple, max_count, keep");
        cases.put("[{name: a, max_size: lots}]", at + ", file 'a': max_size must be bytes or a size such as 5MB, got 'lots'");
        cases.put("[{name: a, max_size: 0}]", at + ", file 'a': max_size must be more than 0, got 0");
        cases.put("[{name: a, keep: 2d}]", at + ", file 'a': keep must be seconds or a time such as 30m, got '2d'");
        cases.put("[{name: a, max_count: 3}]", at + ", file 'a': max_count needs `multiple: true`");
        cases.put("[{name: a, multiple: true, max_count: 0}]", at + ", file 'a': max_count must be a whole number, 1 or more");
        cases.put("[a, a]", at + ", file 'a': a route takes each file name once; use `multiple: true` for several");
        cases.put("[_a]", at + ", file '_a': the engine sets that name in the job's data; name the file another way");
        cases.put("[{name: a, types: [png]}]", at + ", file 'a': types must be media types such as image/png or image/*");
        cases.put("[{name: a, required: \"maybe\"}]", at + ", file 'a': required must be true or false");
        cases.put("[{max_size: 1KB}]", at + ": each file needs a `name`, the form field it arrives in");
        cases.put("photo", at + ": files must be a list of the files the route takes");
        cases.put("[3]", at + ": each file is a name, or a map with `name`");
        int n = 0;
        for (Map.Entry<String, String> c : cases.entrySet()) {
            Path dir = Files.createDirectory(tmp.resolve("bad" + n++));
            Files.writeString(dir.resolve("bad.yaml"), "workflow_name: bad\napi:\n  - route: /up\n    method: POST\n    files: "
                    + c.getKey() + "\n    steps: [{id: s, activity: A}]\n");
            LiveEngine e = new LiveEngine();
            Exception ex = assertThrows(Exception.class, () -> e.loadBlueprintsFromDirectory(dir.toString()), c.getKey());
            assertTrue(String.valueOf(ex.getMessage()).contains(c.getValue()), c.getKey() + ": " + ex.getMessage());
        }
        Path dir = Files.createDirectory(tmp.resolve("get"));
        Files.writeString(dir.resolve("bad.yaml"), "workflow_name: bad\napi:\n  - route: /up\n    method: GET\n    files: [a]\n    steps: [{id: s, activity: A}]\n");
        Exception ex = assertThrows(Exception.class, () -> new LiveEngine().loadBlueprintsFromDirectory(dir.toString()));
        assertTrue(ex.getMessage().contains("blueprint \"bad\": route GET /up: only a POST, PUT or PATCH route takes files"), ex.getMessage());
    }

    @Test
    public void sizesAndTimes() {
        assertEquals(5L << 20, FileSpec.parseSize("5MB", "x"));
        assertEquals(1536, FileSpec.parseSize("1.5 KB", "x"));
        assertEquals(2048, FileSpec.parseSize("2KiB", "x"));
        assertEquals(700, FileSpec.parseSize(700, "x"));
        assertEquals(1800.0, FileSpec.parseKeep("30m", "x"));
        assertEquals(7200.0, FileSpec.parseKeep("2h", "x"));
        assertEquals(90.0, FileSpec.parseKeep(90, "x"));
        assertEquals("5 MB", FileSpec.readableSize(5L << 20));
        assertEquals("1500 bytes", FileSpec.readableSize(1500));
    }

    @Test
    public void aRouteWithAnUnderscoredPathParameterMatches() throws Exception {
        // Before D45 a {order_id} route never matched: Java group names can't hold `_`.
        HttpResponse<String> r = upload("/api/orders/o_9/photos", List.of(new FilePart("photo", "a.txt", "text/plain", "x")), Map.of(), Map.of());
        assertEquals(201, r.statusCode(), r.body());
        assertEquals("o_9", body(r).get("order_id"));
    }
}
