// Runs the conformance cases on the Java SDK and prints the results as JSON.
//
// The Java SDK has its own engine (it doesn't run on the core). run.sh compiles
// this file against the SDK built from ../../../../java, so it always runs this
// checkout's code:
//
//   java -cp <classes>:<the SDK's classpath> Runner <cases dir>

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.node.ArrayNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import io.octopus.live.LiveEngine;
import io.octopus.live.domain.models.ExecutionState;
import io.octopus.live.domain.models.StepExecutionTrace;

import javax.tools.JavaCompiler;
import javax.tools.ToolProvider;
import java.io.File;
import java.io.PrintStream;
import java.net.URI;
import java.net.URL;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.net.URLClassLoader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.stream.Stream;

public class Runner {
    static final ObjectMapper MAPPER = new ObjectMapper();
    static final long ASYNC_WAIT_MS = 5000;

    public static void main(String[] args) throws Exception {
        // The engine prints to stdout as it runs; stdout is for the results only.
        PrintStream out = System.out;
        System.setOut(System.err);

        Path casesDir = Paths.get(args.length > 0 ? args[0] : "../../cases");
        List<Path> dirs = new ArrayList<>();
        try (Stream<Path> s = Files.list(casesDir)) {
            s.filter(d -> Files.exists(d.resolve("case.json"))).sorted().forEach(dirs::add);
        }
        ObjectNode cases = MAPPER.createObjectNode();
        for (Path dir : dirs) {
            cases.set(dir.getFileName().toString(), runCase(dir));
        }
        ObjectNode result = MAPPER.createObjectNode();
        result.put("engine", "java");
        result.set("cases", cases);
        out.println(MAPPER.writeValueAsString(result));
        out.flush();
        // The engine's executor threads aren't daemons.
        System.exit(0);
    }

    @SuppressWarnings("unchecked")
    static ArrayNode runCase(Path dir) throws Exception {
        Map<String, Object> testCase = MAPPER.readValue(dir.resolve("case.json").toFile(), Map.class);
        String workflow = (String) testCase.get("workflow");
        boolean shared = Boolean.TRUE.equals(testCase.get("shared_engine"));
        ArrayNode runs = MAPPER.createArrayNode();
        Calls calls = new Calls();
        LiveEngine engine = null;
        Live live = null;

        try {
            for (Object runObj : (List<Object>) testCase.get("runs")) {
                Map<String, Object> run = (Map<String, Object>) runObj;
                if (live == null || !shared) {
                    if (live != null) live.close();
                    live = null;
                    calls = new Calls();
                    try {
                        live = new Live(dir, testCase, calls);
                    } catch (Throwable e) {
                        ObjectNode r = MAPPER.createObjectNode();
                        r.put("load_error", e.getClass().getSimpleName() + ": " + e.getMessage());
                        runs.add(r);
                        continue;
                    }
                }
                runOne(live, run, workflow, calls, runs);
            }
        } finally {
            if (live != null) live.close();
        }
        return runs;
    }

    @SuppressWarnings("unchecked")
    static void runOne(Live live, Map<String, Object> run, String workflow, Calls calls, ArrayNode runs) throws Exception {
        LiveEngine engine = live.engine;
        {

            if (Boolean.TRUE.equals(run.get("diagram"))) {
                ObjectNode r = MAPPER.createObjectNode();
                r.set("diagram", diagram(engine, workflow));
                runs.add(r);
                return;
            }

            if (run.get("request") != null) {
                // The job starts through the SDK's HTTP server, as a client would start it.
                ArrayNode before = actAll(live, run, "before", "", calls);
                ObjectNode http = live.send((Map<String, Object>) run.get("request"), "");
                String job = answeredJob(http);
                ObjectNode r = MAPPER.createObjectNode();
                r.set("http", http);
                r.putNull("state");
                r.set("stored", job.isEmpty() ? null : storedState(live.engine, job, false));
                r.putNull("error");
                calls.writeTo(r);
                if (before != null) r.set("before", before);
                ArrayNode then = actAll(live, run, "then", job, calls);
                if (then != null) r.set("then", then);
                runs.add(r);
                return;
            }

            Map<String, Object> input = new HashMap<>();
            if (run.get("input") instanceof Map) {
                input.putAll((Map<String, Object>) run.get("input"));
            }
            String givenJobId = input.get("job_id") instanceof String && !((String) input.get("job_id")).isEmpty()
                    ? (String) input.get("job_id") : null;

            ArrayNode events = null;
            if (Boolean.TRUE.equals(run.get("events"))) {
                ArrayNode collected = MAPPER.createArrayNode();
                events = collected;
                engine.getWorkflowUseCase().streamEvents(givenJobId, ev -> {
                    ObjectNode e = MAPPER.createObjectNode();
                    e.put("event", ev.getEvent());
                    e.set("data", MAPPER.valueToTree(ev.getData()));
                    synchronized (collected) {
                        collected.add(e);
                    }
                });
            }

            JsonNode state = null;
            String error = null;
            Set<String> jobsBefore = jobIds(engine, workflow);
            try {
                state = MAPPER.valueToTree(engine.executeSync(workflow, input));
            } catch (Throwable e) {
                // A failed run throws after the engine has stored the job; its
                // state is that job, as for the .NET SDK.
                error = e.getClass().getSimpleName() + ": " + e.getMessage();
                String jobId = givenJobId;
                if (jobId == null) {
                    Set<String> after = jobIds(engine, workflow);
                    after.removeAll(jobsBefore);
                    jobId = after.stream().findFirst().orElse(null);
                }
                if (jobId != null) {
                    ExecutionState st = engine.getStateStore().getState(jobId);
                    if (st != null) state = MAPPER.valueToTree(st);
                }
            }

            JsonNode stored = null;
            String stateJobId = state != null && state.hasNonNull("job_id") ? state.get("job_id").asText() : "";
            if (!stateJobId.isEmpty()) {
                stored = storedState(engine, stateJobId, Boolean.TRUE.equals(run.get("wait_async")));
            }

            if (events != null) {
                // Java's event stream never ends on its own; give the last events a moment.
                waitForLastEvent(events, 1000);
            }

            ObjectNode r = MAPPER.createObjectNode();
            if (events != null) {
                synchronized (events) {
                    r.set("events", events.deepCopy());
                }
            } else {
                r.putNull("events");
            }
            r.set("state", state);
            r.set("stored", stored);
            if (error == null) r.putNull("error"); else r.put("error", error);
            calls.writeTo(r);
            String thenJob = !stateJobId.isEmpty() ? stateJobId : (givenJobId != null ? givenJobId : "");
            if (run.containsKey("before") || run.containsKey("then")) {
                // Signals and the clock (D24) aren't in the Java SDK yet; requests and restarts are.
                ArrayNode then = actAll(live, run, "then", thenJob, calls);
                if (then != null) r.set("then", then);
            }
            runs.add(r);
        }
    }

    /** A run's `before` or `then` actions, in order (README: "Signals, time and HTTP"). */
    @SuppressWarnings("unchecked")
    static ArrayNode actAll(Live live, Map<String, Object> run, String key, String jobId, Calls calls) throws Exception {
        if (!(run.get(key) instanceof List)) return null;
        ArrayNode out = MAPPER.createArrayNode();
        for (Object a : (List<Object>) run.get(key)) {
            out.add(act(live, (Map<String, Object>) a, jobId, calls));
        }
        return out;
    }

    @SuppressWarnings("unchecked")
    static ObjectNode act(Live live, Map<String, Object> action, String jobId, Calls calls) throws Exception {
        ObjectNode r = MAPPER.createObjectNode();
        if (Boolean.TRUE.equals(action.get("restart"))) {
            try {
                live.restart();
            } catch (Throwable e) {
                r.put("load_error", e.getClass().getSimpleName() + ": " + e.getMessage());
                return r;
            }
            r.putNull("state");
        } else if (action.get("request") instanceof Map) {
            r.set("http", live.send((Map<String, Object>) action.get("request"), jobId));
            r.putNull("state");
        } else {
            r.put("unsupported", action.containsKey("signal") ? "signal"
                    : action.containsKey("advance_clock_s") ? "advance_clock_s" : "this action");
            return r;
        }
        r.set("stored", jobId.isEmpty() ? null : storedState(live.engine, jobId, false));
        r.putNull("error");
        calls.writeTo(r);
        return r;
    }

    /** The job an answer names in X-Job-ID. */
    static String answeredJob(ObjectNode http) {
        JsonNode headers = http.get("headers");
        for (java.util.Iterator<String> it = headers.fieldNames(); it.hasNext(); ) {
            String k = it.next();
            if (k.equalsIgnoreCase("x-job-id")) return headers.get(k).asText();
        }
        return "";
    }

    /** `{job_id}` replaced in every string. */
    @SuppressWarnings("unchecked")
    static Object withJobId(Object node, String jobId) {
        if (node instanceof String) return ((String) node).replace("{job_id}", jobId);
        if (node instanceof Map) {
            Map<String, Object> out = new LinkedHashMap<>();
            ((Map<String, Object>) node).forEach((k, v) -> out.put(k, withJobId(v, jobId)));
            return out;
        }
        if (node instanceof List) {
            List<Object> out = new ArrayList<>();
            for (Object v : (List<Object>) node) out.add(withJobId(v, jobId));
            return out;
        }
        return node;
    }

    /**
     * The run's engine and its HTTP server on a loopback port, started at the
     * first request. A restart replaces the engine with a new one on the same
     * state store, as after a process restart: no replay cache, no claims;
     * call counts carry on.
     */
    static final class Live {
        final Path dir;
        final Map<String, Object> testCase;
        final Calls calls;
        LiveEngine engine;
        boolean serving;
        final HttpClient client = HttpClient.newHttpClient();

        Live(Path dir, Map<String, Object> testCase, Calls calls) {
            this.dir = dir;
            this.testCase = testCase;
            this.calls = calls;
            this.engine = newEngine(dir, testCase, calls);
        }

        void restart() {
            var store = engine.getStateStore();
            close();
            LiveEngine next = newEngine(dir, testCase, calls);
            next.setStateStore(store);
            engine = next;
        }

        void close() {
            if (serving) {
                engine.stopServer();
                serving = false;
            }
        }

        @SuppressWarnings("unchecked")
        ObjectNode send(Map<String, Object> template, String jobId) throws Exception {
            if (!serving) {
                engine.startServer(0);
                serving = true;
            }
            Map<String, Object> req = (Map<String, Object>) withJobId(template, jobId);
            StringBuilder url = new StringBuilder("http://127.0.0.1:" + engine.getServerPort());
            url.append(req.get("path") == null ? "/" : (String) req.get("path"));
            if (req.get("query") instanceof Map) {
                String sep = url.indexOf("?") < 0 ? "?" : "&";
                for (Map.Entry<String, Object> q : ((Map<String, Object>) req.get("query")).entrySet()) {
                    url.append(sep).append(enc(q.getKey())).append('=').append(enc(text(q.getValue())));
                    sep = "&";
                }
            }
            String method = req.get("method") == null ? "GET" : ((String) req.get("method")).toUpperCase();
            HttpRequest.BodyPublisher body = HttpRequest.BodyPublishers.noBody();
            boolean json = false;
            if (req.get("raw_body") instanceof String) {
                body = HttpRequest.BodyPublishers.ofString((String) req.get("raw_body"), StandardCharsets.UTF_8);
            } else if (req.containsKey("body")) {
                body = HttpRequest.BodyPublishers.ofString(MAPPER.writeValueAsString(req.get("body")), StandardCharsets.UTF_8);
                json = true;
            }
            HttpRequest.Builder b = HttpRequest.newBuilder(URI.create(url.toString())).method(method, body);
            boolean typed = false;
            if (req.get("headers") instanceof Map) {
                for (Map.Entry<String, Object> h : ((Map<String, Object>) req.get("headers")).entrySet()) {
                    b.header(h.getKey(), text(h.getValue()));
                    typed |= h.getKey().equalsIgnoreCase("content-type");
                }
            }
            if (json && !typed) b.header("Content-Type", "application/json");
            HttpResponse<String> res = client.send(b.build(), HttpResponse.BodyHandlers.ofString());
            ObjectNode http = MAPPER.createObjectNode();
            http.put("status", res.statusCode());
            ObjectNode headers = MAPPER.createObjectNode();
            res.headers().map().forEach((k, v) -> { if (!v.isEmpty()) headers.put(k, v.get(0)); });
            http.set("headers", headers);
            String text = res.body();
            if (text == null || text.isEmpty()) {
                http.putNull("body");
            } else {
                try {
                    http.set("body", MAPPER.readTree(text));
                } catch (Exception e) {
                    http.put("body", text);
                }
            }
            return http;
        }

        static String text(Object v) throws Exception {
            return v instanceof String ? (String) v : MAPPER.writeValueAsString(v);
        }

        static String enc(String s) {
            return java.net.URLEncoder.encode(s, StandardCharsets.UTF_8);
        }
    }

    @SuppressWarnings("unchecked")
    static LiveEngine newEngine(Path dir, Map<String, Object> testCase, Calls calls) {
        LiveEngine engine = testCase.get("api_key") instanceof String
                ? new LiveEngine((String) testCase.get("api_key")) : new LiveEngine();
        Map<String, Object> activities = (Map<String, Object>) testCase.get("activities");
        for (Map.Entry<String, Object> a : activities.entrySet()) {
            String name = a.getKey();
            List<Map<String, Object>> entries = (List<Map<String, Object>>) a.getValue();
            engine.registerActivity(name, payload -> {
                int n = calls.record(name);
                Map<String, Object> entry = entries.get(Math.min(n, entries.size() - 1));
                if (entry.get("delay_ms") instanceof Number) {
                    try {
                        Thread.sleep(((Number) entry.get("delay_ms")).longValue());
                    } catch (InterruptedException e) {
                        Thread.currentThread().interrupt();
                    }
                }
                if (entry.containsKey("fail")) {
                    throw TypedErrors.make(entry);
                }
                Map<String, Object> output = new LinkedHashMap<>();
                if (entry.get("echo") instanceof Map) {
                    for (Map.Entry<String, Object> e : ((Map<String, Object>) entry.get("echo")).entrySet()) {
                        output.put(e.getKey(), payload.get(String.valueOf(e.getValue())));
                    }
                }
                // D43, D45: the bytes of the file whose descriptor is in the source, as text.
                if (entry.get("read_file") instanceof Map) {
                    for (Map.Entry<String, Object> e : ((Map<String, Object>) entry.get("read_file")).entrySet()) {
                        byte[] data = io.octopus.live.uploads.UploadedFiles.fileBytes(payload.get(String.valueOf(e.getValue())));
                        output.put(e.getKey(), new String(data, java.nio.charset.StandardCharsets.UTF_8));
                    }
                }
                if (entry.get("return") instanceof Map) {
                    output.putAll((Map<String, Object>) entry.get("return"));
                }
                return output;
            });
        }
        // The case folder holds one blueprint; case.json isn't YAML, so it's skipped.
        engine.loadBlueprintsFromDirectory(dir.toString());
        return engine;
    }

    /** The job as the state store holds it; with waitAsync, once no step is still ASYNC_DISPATCHED. */
    static JsonNode storedState(LiveEngine engine, String jobId, boolean waitAsync) throws InterruptedException {
        long deadline = System.currentTimeMillis() + ASYNC_WAIT_MS;
        while (true) {
            ExecutionState st;
            try {
                st = engine.getStateStore().getState(jobId);
            } catch (Exception e) {
                return null;
            }
            if (st == null) return null;
            boolean pending = false;
            for (StepExecutionTrace t : st.getTraces()) {
                if ("ASYNC_DISPATCHED".equals(t.getStatus())) pending = true;
            }
            if (!waitAsync || !pending || System.currentTimeMillis() > deadline) {
                return MAPPER.valueToTree(st);
            }
            Thread.sleep(20);
        }
    }

    static Set<String> jobIds(LiveEngine engine, String workflow) {
        Set<String> ids = new HashSet<>();
        try {
            for (ExecutionState st : engine.getStateStore().listStates(workflow, 1000)) {
                ids.add(st.getJobId());
            }
        } catch (Exception ignored) {
            // No list: the job is found by its given job_id only.
        }
        return ids;
    }

    /** Waits until a workflow_* end event arrives, or the timeout passes. */
    static void waitForLastEvent(ArrayNode events, long timeoutMs) throws InterruptedException {
        long deadline = System.currentTimeMillis() + timeoutMs;
        while (System.currentTimeMillis() < deadline) {
            synchronized (events) {
                for (JsonNode e : events) {
                    String name = e.path("event").asText();
                    if (name.equals("workflow_completed") || name.equals("workflow_failed")
                            || name.equals("workflow_rolled_back")) {
                        return;
                    }
                }
            }
            Thread.sleep(20);
        }
    }

    /** The visualizer graph with nothing named: {"nodes": [node ids]}. */
    @SuppressWarnings("unchecked")
    static ObjectNode diagram(LiveEngine engine, String workflow) {
        ArrayNode ids = MAPPER.createArrayNode();
        try {
            Map<String, Object> graph = engine.getVisualizerUseCase().compileX6Diagram(workflow, null);
            Object nodes = graph == null ? null : graph.get("nodes");
            if (nodes instanceof List) {
                for (Object node : (List<Object>) nodes) {
                    if (node instanceof Map) ids.add(MAPPER.valueToTree(((Map<String, Object>) node).get("id")));
                }
            }
        } catch (Exception ignored) {
            // No graph: no nodes.
        }
        ObjectNode d = MAPPER.createObjectNode();
        d.set("nodes", ids);
        return d;
    }

    /** Each activity's call count, and every call in order. */
    static final class Calls {
        private final Map<String, Integer> counts = new LinkedHashMap<>();
        private final List<String> sequence = new ArrayList<>();

        synchronized int record(String name) {
            int n = counts.getOrDefault(name, 0);
            counts.put(name, n + 1);
            sequence.add(name);
            return n;
        }

        synchronized void writeTo(ObjectNode result) {
            ObjectNode c = MAPPER.createObjectNode();
            counts.forEach(c::put);
            result.set("calls", c);
            ArrayNode s = MAPPER.createArrayNode();
            sequence.forEach(s::add);
            result.set("sequence", s);
        }
    }

    /**
     * The script's failure. With error_type, an exception of a class by that
     * name whose superclasses are error_bases, most specific first (D14). Java
     * has no way to make a class at run time without a library, so each
     * combination is compiled once with the JDK's compiler, in a package of
     * its own.
     */
    static final class TypedErrors {
        private static final Map<String, Class<?>> CLASSES = new HashMap<>();
        private static Path root;
        private static URLClassLoader loader;
        private static int packages;

        @SuppressWarnings("unchecked")
        static RuntimeException make(Map<String, Object> entry) {
            String message = String.valueOf(entry.get("fail"));
            if (!(entry.get("error_type") instanceof String)) {
                return new RuntimeException(message);
            }
            List<String> bases = entry.get("error_bases") instanceof List
                    ? (List<String>) entry.get("error_bases") : List.of();
            try {
                Class<?> cls = errorClass((String) entry.get("error_type"), bases);
                return (RuntimeException) cls.getConstructor(String.class).newInstance(message);
            } catch (Exception e) {
                throw new IllegalStateException("can't make error type " + entry.get("error_type") + ": " + e, e);
            }
        }

        static synchronized Class<?> errorClass(String type, List<String> bases) throws Exception {
            String key = type + "<" + String.join("<", bases);
            Class<?> cached = CLASSES.get(key);
            if (cached != null) return cached;

            if (root == null) {
                root = Files.createTempDirectory("octopus-conformance-errors");
                root.toFile().deleteOnExit();
                loader = new URLClassLoader(new URL[]{root.toUri().toURL()}, Runner.class.getClassLoader());
            }
            String pkg = "conformance_errors.p" + (packages++);
            Path pkgDir = root.resolve(pkg.replace('.', File.separatorChar));
            Files.createDirectories(pkgDir);

            // The chain, from the type down to the most general base.
            List<String> chain = new ArrayList<>();
            chain.add(type);
            chain.addAll(bases);
            List<String> sources = new ArrayList<>();
            for (int i = 0; i < chain.size(); i++) {
                String name = chain.get(i);
                String parent = i + 1 < chain.size() ? chain.get(i + 1) : "RuntimeException";
                String src = "package " + pkg + ";\n"
                        + "public class " + name + " extends " + parent + " {\n"
                        + "    public " + name + "(String message) { super(message); }\n"
                        + "}\n";
                Path file = pkgDir.resolve(name + ".java");
                Files.write(file, src.getBytes(StandardCharsets.UTF_8));
                sources.add(file.toString());
            }
            JavaCompiler compiler = ToolProvider.getSystemJavaCompiler();
            if (compiler == null) {
                throw new IllegalStateException("no Java compiler: run the runner on a JDK");
            }
            List<String> compileArgs = new ArrayList<>(List.of("-d", root.toString(), "-nowarn"));
            compileArgs.addAll(sources);
            int code = compiler.run(null, null, System.err, compileArgs.toArray(new String[0]));
            if (code != 0) {
                throw new IllegalStateException("javac exited " + code);
            }
            Class<?> cls = loader.loadClass(pkg + "." + type);
            CLASSES.put(key, cls);
            return cls;
        }
    }
}
