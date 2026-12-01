package io.octopus.live;

import com.sun.net.httpserver.HttpExchange;

import java.util.ArrayList;
import java.util.List;

/**
 * How the engine serves its routes. The defaults are the secure ones.
 *
 * <pre>{@code
 * EngineOptions options = new EngineOptions();
 * options.setTooling(EngineOptions.ToolingAccess.API_KEY);
 * options.getTrustedProxies().add("10.0.0.0/8");
 * engine.setOptions(options);
 * }</pre>
 */
public class EngineOptions {

    /** Who may use the tooling routes: the visualizer, job history, timelines, diagrams and the API docs. */
    public enum ToolingAccess {
        /** The default: clients on this machine only, unless the engine has an API key (then the key is required). */
        LOCAL_ONLY,
        /** The engine's API key is required; with no key configured, every request is refused. */
        API_KEY,
        /** Anyone (the behaviour of 1.0.0). */
        OPEN,
        /** The tooling routes answer 404. */
        DISABLED
    }

    /** Decides whether a request may use the tooling routes; when set, it replaces the {@link ToolingAccess} rule. */
    @FunctionalInterface
    public interface ToolingAuthorizer {
        boolean allow(HttpExchange exchange);
    }

    private ToolingAccess tooling = ToolingAccess.LOCAL_ONLY;
    private ToolingAuthorizer toolingAuthorizer;
    private List<String> trustedProxies = new ArrayList<>();

    public ToolingAccess getTooling() {
        return tooling;
    }

    public void setTooling(ToolingAccess tooling) {
        this.tooling = tooling != null ? tooling : ToolingAccess.LOCAL_ONLY;
    }

    public ToolingAuthorizer getToolingAuthorizer() {
        return toolingAuthorizer;
    }

    /** When set, it alone decides access to the tooling routes (unless they are {@link ToolingAccess#DISABLED}). */
    public void setToolingAuthorizer(ToolingAuthorizer toolingAuthorizer) {
        this.toolingAuthorizer = toolingAuthorizer;
    }

    /**
     * Proxies (addresses or CIDR ranges) whose {@code X-Forwarded-For} / {@code X-Real-IP}
     * name the client. Empty (the default): the TCP peer is the client, so no one can pick
     * their own IP.
     */
    public List<String> getTrustedProxies() {
        return trustedProxies;
    }

    public void setTrustedProxies(List<String> trustedProxies) {
        this.trustedProxies = trustedProxies != null ? new ArrayList<>(trustedProxies) : new ArrayList<>();
    }
}
