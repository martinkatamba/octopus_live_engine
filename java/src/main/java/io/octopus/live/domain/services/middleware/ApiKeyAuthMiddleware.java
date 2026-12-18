package io.octopus.live.domain.services.middleware;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;

public class ApiKeyAuthMiddleware extends LiveMiddleware {
    private String headerName = "X-API-Key";
    // Empty until configured: with no keys, no request passes.
    private Set<String> validKeys = new HashSet<>();
    // Keys by name (D30): the caller is known by its key's name.
    private Map<String, String> namedKeys = new LinkedHashMap<>();

    public ApiKeyAuthMiddleware() {
        super("ApiKeyAuthMiddleware");
    }

    public String getHeaderName() { return headerName; }
    public void setHeaderName(String headerName) { this.headerName = headerName != null ? headerName : "X-API-Key"; }

    public Set<String> getValidKeys() { return validKeys; }
    public void setValidKeys(Set<String> validKeys) { this.validKeys = validKeys != null ? validKeys : new HashSet<>(); }

    /** Keys given by name (D30), name to key; a caller with one is its name. */
    public Map<String, String> getNamedKeys() { return namedKeys; }
    public void setNamedKeys(Map<String, String> namedKeys) { this.namedKeys = namedKeys != null ? namedKeys : new LinkedHashMap<>(); }

    /**
     * The client_id of the caller with {@code key}: its name for a key given
     * by name, else its fingerprint; null when no key matches. Keys are
     * compared in constant time.
     */
    public String match(String key) {
        if (key == null || key.isEmpty()) return null;
        byte[] presented = key.getBytes(StandardCharsets.UTF_8);
        for (Map.Entry<String, String> e : namedKeys.entrySet()) {
            if (MessageDigest.isEqual(e.getValue().getBytes(StandardCharsets.UTF_8), presented)) return e.getKey();
        }
        for (String k : validKeys) {
            if (MessageDigest.isEqual(k.getBytes(StandardCharsets.UTF_8), presented)) return Caller.apiKeyFingerprint(k);
        }
        return null;
    }

    @Override
    public void process(LiveRequestContext ctx) throws OctopusMiddlewareException {
        if (shouldSkip(ctx.getPath())) {
            return;
        }

        String key = ctx.getHeaders().get(headerName);
        if (key == null || key.isBlank()) {
            key = ctx.getHeaders().get(headerName.toLowerCase());
        }

        if ((key == null || key.isBlank()) && letsMissingCredentialOn()) {
            return; // the engine's check decides (D30)
        }
        String clientId = match(key);
        if (clientId == null) {
            throw new InvalidApiKeyException("Invalid or missing '" + headerName + "' header");
        }
        // The caller (D30): an application, so client_id, never user_id.
        ctx.setAuth("api_key");
        ctx.setClientId(clientId);
    }
}
