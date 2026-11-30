// Hello world for the OCTOPUS Live Engine.
//
//   mvn -q compile exec:java
//
// Then call it, and open the visualizer:
//
//   curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada"}'
//   open http://localhost:8001/visualizer?domain=hello_world
package hello;

import io.octopus.live.LiveEngine;

import java.util.Arrays;
import java.util.Map;
import java.util.stream.Collectors;

public class HelloWorld {

    public static void main(String[] args) throws Exception {
        LiveEngine engine = new LiveEngine();

        // Activities are plain functions: a map in, a map out. The blueprint
        // (hello_world.yaml) names them and decides the order they run in.
        // What each returns is merged into the job's data, so later steps see it.

        engine.registerActivity("CheckName", input -> {
            String name = String.valueOf(input.getOrDefault("name", "")).trim();
            if (name.isEmpty() || name.equals("null")) {
                throw new IllegalArgumentException("name is required");
            }
            return Map.of("name", titleCase(name));
        });

        engine.registerActivity("Greeting", input ->
            Map.of("greeting", "Hello, " + input.get("name") + "!"));

        engine.registerActivity("VipGreeting", input ->
            Map.of("greeting", "Welcome back, " + input.get("name") + "! Your usual table is ready."));

        engine.registerActivity("Reply", input ->
            Map.of("message", input.get("greeting")));

        // Every blueprint in this folder: hello_world.yaml.
        engine.loadBlueprintsFromDirectory(".");

        // Your declared routes, plus the visualizer and job history.
        int port = Integer.parseInt(System.getenv().getOrDefault("PORT", "8001"));
        engine.startServer(port);
        System.out.println("Listening on http://localhost:" + port + "; the visualizer is at /visualizer?domain=hello_world");
    }

    /** "ada lovelace" -> "Ada Lovelace". */
    static String titleCase(String s) {
        return Arrays.stream(s.toLowerCase().split("\\s+"))
            .map(w -> Character.toUpperCase(w.charAt(0)) + w.substring(1))
            .collect(Collectors.joining(" "));
    }
}
