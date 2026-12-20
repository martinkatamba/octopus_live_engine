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
import java.net.URL;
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

        for (Object runObj : (List<Object>) testCase.get("runs")) {
            Map<String, Object> run = (Map<String, Object>) runObj;
            if (engine == null || !shared) {
                engine = null;
                calls = new Calls();
                try {
                    engine = newEngine(dir, testCase, calls);
                } catch (Throwable e) {
                    ObjectNode r = MAPPER.createObjectNode();
                    r.put("load_error", e.getClass().getSimpleName() + ": " + e.getMessage());
                    runs.add(r);
                    continue;
                }
            }

            if (Boolean.TRUE.equals(run.get("diagram"))) {
                ObjectNode r = MAPPER.createObjectNode();
                r.set("diagram", diagram(engine, workflow));
                runs.add(r);
                continue;
            }

            if (run.get("request") != null) {
                // Requests and actions (D24) aren't wired into this runner yet.
                ObjectNode r = MAPPER.createObjectNode();
                r.put("unsupported", "request");
                runs.add(r);
                continue;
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
            runs.add(r);
        }
        return runs;
    }

    @SuppressWarnings("unchecked")
    static LiveEngine newEngine(Path dir, Map<String, Object> testCase, Calls calls) {
        LiveEngine engine = new LiveEngine();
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
