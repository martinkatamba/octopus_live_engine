package io.octopus.live.domain.services.middleware;

import io.octopus.live.domain.models.MiddlewareExceptionConfig;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicBoolean;

public class ApiKeyAuthMiddleware extends LiveMiddleware {
    /** How many found callers a lookup keeps at most (D31). */
    public static final int LOOKUP_CACHE_MAX = 10_000;

    private String headerName = "X-API-Key";
    // Empty until configured: with no keys, no request passes.
    private Set<String> validKeys = new HashSet<>();
    // Keys by name (D30): the caller is known by its key's name.
    private Map<String, String> namedKeys = new LinkedHashMap<>();
    // The roles of the caller with a named key, by its name (D31).
    private Map<String, List<String>> keyRoles = new LinkedHashMap<>();
    // The activity that looks up a key no static key matches (D31), and how
    // long a caller it found is remembered.
    private String lookupActivity;
    private int cacheSeconds;
    private final Map<String, Cached> lookupCache = new LinkedHashMap<>();
    private final AtomicBoolean missingLogged = new AtomicBoolean();

    /** Who a key belongs to: its client_id and roles. */
    public record KeyCaller(String clientId, List<String> roles) {}

    private record Cached(long atNanos, KeyCaller caller) {}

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

    /** The roles of the caller with a named key, by its name (D31). */
    public Map<String, List<String>> getKeyRoles() { return keyRoles; }
    public void setKeyRoles(Map<String, List<String>> keyRoles) { this.keyRoles = keyRoles != null ? keyRoles : new LinkedHashMap<>(); }

    /**
     * The activity asked about keys no static key matches (D31): it gets
     * {@code key_sha256}, {@code header}, {@code route} and {@code method},
     * never the key, and answers {@code client_id} and {@code roles}, or
     * nothing for an unknown key. Null for none.
     */
    public String getLookupActivity() { return lookupActivity; }
    public void setLookupActivity(String activity) {
        this.lookupActivity = activity != null && !activity.isBlank() ? activity.trim() : null;
    }

    /** How long a caller the lookup found is remembered; 0, the default, for not at all. */
    public int getCacheSeconds() { return cacheSeconds; }
    public void setCacheSeconds(int cacheSeconds) { this.cacheSeconds = Math.max(0, cacheSeconds); }

    /** A key's SHA-256 in lowercase hex, what a lookup activity gets (D31). */
    public static String apiKeySha256(String key) {
        try {
            return HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(key.getBytes(StandardCharsets.UTF_8)));
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    /**
     * The client_id of the caller with {@code key}: its name for a key given
     * by name, else its fingerprint; null when no static key matches. Keys
     * are compared in constant time.
     */
    public String match(String key) {
        KeyCaller caller = staticCaller(key);
        return caller != null ? caller.clientId() : null;
    }

    /** The caller with one of the static keys, or null. */
    public KeyCaller staticCaller(String key) {
        if (key == null || key.isEmpty()) return null;
        byte[] presented = key.getBytes(StandardCharsets.UTF_8);
        for (Map.Entry<String, String> e : namedKeys.entrySet()) {
            if (MessageDigest.isEqual(e.getValue().getBytes(StandardCharsets.UTF_8), presented)) {
                return new KeyCaller(e.getKey(), List.copyOf(keyRoles.getOrDefault(e.getKey(), List.of())));
            }
        }
        for (String k : validKeys) {
            if (MessageDigest.isEqual(k.getBytes(StandardCharsets.UTF_8), presented)) {
                return new KeyCaller(Caller.apiKeyFingerprint(k), List.of());
            }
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
        KeyCaller caller = staticCaller(key);
        if (caller == null && key != null && !key.isEmpty() && lookupActivity != null) {
            caller = lookup(ctx, key);
        }
        if (caller == null) {
            throw new InvalidApiKeyException("Invalid or missing '" + headerName + "' header");
        }
        // The caller (D30): an application, so client_id, never user_id; and
        // its roles (D31).
        ctx.setAuth("api_key");
        ctx.setClientId(caller.clientId());
        ctx.setRoles(caller.roles());
    }

    /**
     * Asks the lookup activity about {@code key} by its SHA-256 (D31): the
     * caller, or null for an unknown key. Neither the hash nor the answer is
     * logged or kept, apart from the cache of found callers.
     *
     * @throws ApiKeyLookupFailedException when the activity fails, is missing or answers nonsense
     * @throws OctopusMiddlewareException the activity's own error, when {@code exceptions} names it
     */
    KeyCaller lookup(LiveRequestContext ctx, String key) {
        String digest = apiKeySha256(key);
        long now = System.nanoTime();
        synchronized (lookupCache) {
            Cached hit = lookupCache.get(digest);
            if (hit != null) {
                if (now - hit.atNanos() < cacheSeconds * 1_000_000_000L) return hit.caller();
                lookupCache.remove(digest);
            }
        }
        if (activityExecutor == null || !activityExecutor.hasActivity(lookupActivity)) {
            if (missingLogged.compareAndSet(false, true)) {
                System.err.println("⚠️ [ApiKeyAuthMiddleware] activity '" + lookupActivity
                    + "' isn't registered; keys no static key matches are answered 503");
            }
            throw new ApiKeyLookupFailedException();
        }
        Map<String, Object> payload = new LinkedHashMap<>();
        payload.put("key_sha256", digest);
        payload.put("header", headerName);
        payload.put("route", ctx.getPath());
        payload.put("method", ctx.getMethod());
        Map<String, Object> answer;
        try {
            answer = activityExecutor.executeActivity(lookupActivity, payload);
        } catch (Exception e) {
            OctopusMiddlewareException mapped = mapped(e);
            if (mapped != null) throw mapped;
            System.err.println("⚠️ [ApiKeyAuthMiddleware] activity '" + lookupActivity + "' failed: " + e.getMessage());
            throw new ApiKeyLookupFailedException();
        }
        KeyCaller caller;
        try {
            caller = callerFromAnswer(answer);
        } catch (IllegalArgumentException bad) {
            System.err.println("⚠️ [ApiKeyAuthMiddleware] activity '" + lookupActivity + "' " + bad.getMessage());
            throw new ApiKeyLookupFailedException();
        }
        if (caller != null && cacheSeconds > 0) {
            synchronized (lookupCache) {
                long ttl = cacheSeconds * 1_000_000_000L;
                if (lookupCache.size() >= LOOKUP_CACHE_MAX) {
                    lookupCache.values().removeIf(c -> now - c.atNanos() >= ttl);
                }
                if (lookupCache.size() >= LOOKUP_CACHE_MAX) {
                    // Kept in the order found, so the first is the oldest.
                    lookupCache.remove(lookupCache.keySet().iterator().next());
                }
                lookupCache.put(digest, new Cached(now, caller));
            }
        }
        return caller;
    }

    /**
     * The lookup activity's own error as the middleware's {@code exceptions}
     * name it, matched as a step's are (its name, or a part of its
     * message), or null: the entry's code (503 without one) and message.
     */
    private OctopusMiddlewareException mapped(Exception e) {
        Throwable root = e;
        while (root.getCause() != null && root != root.getCause()
                && (root instanceof RuntimeException && root.getClass() == RuntimeException.class)) {
            root = root.getCause();
        }
        String name = root instanceof OctopusMiddlewareException ome ? ome.getErrorName() : root.getClass().getSimpleName();
        String text = String.valueOf(root.getMessage()).toLowerCase(Locale.ROOT);
        for (MiddlewareExceptionConfig ec : exceptions) {
            String want = ec.getException();
            if (want == null || want.isBlank()) continue;
            if (want.equalsIgnoreCase(name) || text.contains(want.toLowerCase(Locale.ROOT))) {
                int code = ec.getCode() > 0 ? ec.getCode() : 503;
                String message = ec.getMessage() != null ? ec.getMessage() : root.getMessage();
                return new OctopusMiddlewareException(want, code, message);
            }
        }
        return null;
    }

    /**
     * The caller a lookup activity answered (D31): null for an unknown key
     * (nothing, or only nulls).
     *
     * @throws IllegalArgumentException for an answer without a client_id or with roles that aren't names
     */
    static KeyCaller callerFromAnswer(Map<String, Object> answer) {
        if (answer == null || answer.values().stream().allMatch(v -> v == null)) return null;
        if (!(answer.get("client_id") instanceof String clientId) || clientId.isBlank()) {
            throw new IllegalArgumentException("answered without a client_id (a non-empty string)");
        }
        List<String> roles = new ArrayList<>();
        Object raw = answer.get("roles");
        if (raw instanceof List<?> list) {
            for (Object r : list) {
                if (!(r instanceof String s) || s.isBlank()) {
                    throw new IllegalArgumentException("answered roles that aren't a list of names");
                }
                roles.add(s.trim());
            }
        } else if (raw != null) {
            throw new IllegalArgumentException("answered roles that aren't a list of names");
        }
        return new KeyCaller(clientId, List.copyOf(roles));
    }
}
