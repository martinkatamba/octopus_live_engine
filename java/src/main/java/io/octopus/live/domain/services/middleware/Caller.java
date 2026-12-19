package io.octopus.live.domain.services.middleware;

import io.octopus.live.domain.models.MiddlewareConfig;
import io.octopus.live.domain.models.WorkflowBlueprint;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TreeMap;

/**
 * D30: who called, and how. The rules a blueprint's auth settings follow,
 * shared by {@link WorkflowBlueprint#validate()} and the middleware, as the
 * core reads them.
 */
public final class Caller {
    private Caller() {}

    /** The names an audit's {@code fields} may list. */
    public static final List<String> AUDIT_FIELD_NAMES = List.of(
        "job_id", "route", "method", "status_code", "duration_ms", "client_ip", "auth", "client_id", "user_id", "roles");

    /**
     * The audit payload without {@code fields}, the same in every engine.
     * {@code roles} (D31) is an audit field but not a default one.
     */
    public static final List<String> DEFAULT_AUDIT_FIELDS = List.of(
        "job_id", "route", "method", "status_code", "duration_ms", "auth", "client_id", "user_id");

    /** Headers an audit never records; the auth middlewares' own headers are refused too. */
    public static final List<String> AUDIT_CREDENTIAL_HEADERS = List.of(
        "Authorization", "Cookie", "Proxy-Authorization", "X-API-Key");

    /** One entry of an audit's {@code fields}: kind is name, claim, header or query; key is what it arrives under. */
    public record AuditField(String kind, String key) {}

    /**
     * The keys of an API key middleware: those given in a list, those given
     * by name (sorted by name), and the roles of the caller with a named key,
     * by its name (D31).
     */
    public record ApiKeys(List<String> listed, Map<String, String> named, Map<String, List<String>> roles) {
        /** Keys without roles, as before D31. */
        public ApiKeys(List<String> listed, Map<String, String> named) {
            this(listed, named, new LinkedHashMap<>());
        }
    }

    /**
     * A key's fingerprint, the {@code client_id} of a caller whose key was
     * given in a list: {@code key:} and the first 8 hex digits of its
     * SHA-256, enough to tell keys apart and see which to rotate, never
     * enough to use.
     */
    public static String apiKeyFingerprint(String key) {
        try {
            byte[] sum = MessageDigest.getInstance("SHA-256").digest(key.getBytes(StandardCharsets.UTF_8));
            return "key:" + HexFormat.of().formatHex(sum, 0, 4);
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    /**
     * An audit's {@code fields}: the default set when null. Refused, as the
     * core refuses them: a value that isn't a list of strings, an unknown
     * name or prefix, two fields arriving under one name, and a header in
     * {@code credentialHeaders} (compared case-insensitively).
     */
    public static List<AuditField> parseAuditFields(Object value, List<String> credentialHeaders) {
        List<AuditField> out = new ArrayList<>();
        if (value == null) {
            for (String n : DEFAULT_AUDIT_FIELDS) out.add(new AuditField("name", n));
            return out;
        }
        if (!(value instanceof List<?> items)) {
            throw new IllegalArgumentException("fields must be a list");
        }
        for (Object item : items) {
            if (!(item instanceof String s)) {
                throw new IllegalArgumentException("audit field " + item + " is not a string");
            }
            String entry = s.trim();
            AuditField f;
            int colon = entry.indexOf(':');
            if (colon >= 0) {
                String prefix = entry.substring(0, colon).trim();
                String name = entry.substring(colon + 1).trim();
                if (!List.of("claim", "header", "query").contains(prefix)) {
                    throw new IllegalArgumentException("unknown audit field prefix '" + prefix + "' in '" + entry
                        + "'; use claim:, header: or query:");
                }
                if (name.isEmpty()) {
                    throw new IllegalArgumentException("audit field '" + entry + "' names nothing");
                }
                if (prefix.equals("header")) {
                    for (String h : credentialHeaders) {
                        if (h.equalsIgnoreCase(name)) {
                            throw new IllegalArgumentException("audit field '" + entry
                                + "' would record a credential; an audit never records the " + name + " header");
                        }
                    }
                }
                f = new AuditField(prefix, name);
            } else if (AUDIT_FIELD_NAMES.contains(entry)) {
                f = new AuditField("name", entry);
            } else {
                throw new IllegalArgumentException("unknown audit field '" + entry + "'; use one of "
                    + String.join(", ", AUDIT_FIELD_NAMES) + ", or claim:, header: or query:");
            }
            for (AuditField prev : out) {
                if (prev.key().equals(f.key())) {
                    throw new IllegalArgumentException("two audit fields arrive as '" + f.key() + "'; list each name once");
                }
            }
            out.add(f);
        }
        return out;
    }

    /**
     * The environment variable an API key middleware reads its keys from when
     * its config gives none: {@code name=key} or {@code name=key:role1|role2}
     * pairs, separated by commas.
     */
    public static final String API_KEYS_ENV = "OCTOPUS_API_KEYS";

    /**
     * An API key middleware's keys: {@code api_keys} wins over
     * {@code valid_keys}; each may be a list or a map from a name to a key
     * (D30), or to {@code {key, roles}} (D31). With neither, the keys come
     * from {@code OCTOPUS_API_KEYS}, as {@code jwt_secret} falls back to
     * {@code OCTOPUS_JWT_SECRET}. Refused: a map with an empty name or key, a
     * key that isn't a string, one key under two names, and roles that aren't
     * a list of plain names.
     */
    public static ApiKeys parseApiKeys(Map<String, Object> config) {
        return parseApiKeys(config, System.getenv(API_KEYS_ENV));
    }

    /** {@link #parseApiKeys(Map)}, with {@code env} as the value of {@code OCTOPUS_API_KEYS}. */
    public static ApiKeys parseApiKeys(Map<String, Object> config, String env) {
        Map<String, Object> cfg = config != null ? config : Map.of();
        Object value = cfg.get("api_keys") != null ? cfg.get("api_keys") : cfg.get("valid_keys");
        if (value == null) {
            return readApiKeysEnv(env);
        }
        ApiKeys keys = new ApiKeys(new ArrayList<>(), new LinkedHashMap<>(), new LinkedHashMap<>());
        if (value instanceof List<?> list) {
            for (Object o : list) if (o != null && !String.valueOf(o).isBlank()) keys.listed().add(String.valueOf(o));
        } else if (value instanceof Map<?, ?> map) {
            Map<String, Object> sorted = new TreeMap<>();
            for (Map.Entry<?, ?> e : map.entrySet()) sorted.put(String.valueOf(e.getKey()), e.getValue());
            for (Map.Entry<String, Object> e : sorted.entrySet()) {
                String name = e.getKey();
                if (name.isBlank()) {
                    throw new IllegalArgumentException("an API key's name can't be empty");
                }
                Object entry = e.getValue();
                String key;
                List<String> roles = new ArrayList<>();
                if (entry instanceof Map<?, ?> fields) {
                    for (Object k : new TreeMap<>(stringKeys(fields)).keySet()) {
                        if (!"key".equals(k) && !"roles".equals(k)) {
                            throw new IllegalArgumentException("API key " + quote(name) + " has " + quote(String.valueOf(k))
                                + "; give only key and roles");
                        }
                    }
                    key = keyString(name, fields.get("key"));
                    Object rawRoles = fields.get("roles");
                    if (rawRoles instanceof List<?> rl) {
                        for (Object r : rl) {
                            if (!(r instanceof String rs)) {
                                throw new IllegalArgumentException("the roles of API key " + quote(name) + " must be a list of names");
                            }
                            roles.add(checkRole(name, rs));
                        }
                    } else if (rawRoles != null) {
                        throw new IllegalArgumentException("the roles of API key " + quote(name) + " must be a list of names");
                    }
                } else {
                    key = keyString(name, entry);
                }
                addNamedKey(keys, name, key, roles);
            }
        } else if (!String.valueOf(value).isBlank()) {
            keys.listed().add(String.valueOf(value));
        }
        return keys;
    }

    private static Map<String, Object> stringKeys(Map<?, ?> map) {
        Map<String, Object> out = new LinkedHashMap<>();
        for (Map.Entry<?, ?> e : map.entrySet()) out.put(String.valueOf(e.getKey()), e.getValue());
        return out;
    }

    private static String quote(String s) {
        return "\"" + s.replace("\\", "\\\\").replace("\"", "\\\"") + "\"";
    }

    private static String keyString(String name, Object value) {
        if (value == null || (value instanceof String s && s.isEmpty())) {
            throw new IllegalArgumentException("API key " + quote(name) + " is empty");
        }
        if (!(value instanceof String key)) {
            throw new IllegalArgumentException("API key " + quote(name) + " must be a string");
        }
        return key;
    }

    /** A role of a named key: not empty, and without {@code ,}, {@code :} or {@code |} (D31). */
    private static String checkRole(String name, String role) {
        String r = role.trim();
        if (r.isEmpty()) {
            throw new IllegalArgumentException("API key " + quote(name) + " has an empty role");
        }
        if (r.indexOf(',') >= 0 || r.indexOf(':') >= 0 || r.indexOf('|') >= 0) {
            throw new IllegalArgumentException("API key " + quote(name) + " has a role holding ',', ':' or '|'");
        }
        return r;
    }

    private static void addNamedKey(ApiKeys keys, String name, String key, List<String> roles) {
        for (Map.Entry<String, String> e : keys.named().entrySet()) {
            if (e.getValue().equals(key)) {
                throw new IllegalArgumentException("API keys " + quote(e.getKey()) + " and " + quote(name)
                    + " are the same key; give each caller its own");
            }
        }
        keys.named().put(name, key);
        if (!roles.isEmpty()) keys.roles().put(name, roles);
    }

    /** {@link #readApiKeysEnv(String)} without the keys' roles: name to key. */
    public static Map<String, String> parseApiKeysEnv(String value) {
        return readApiKeysEnv(value).named();
    }

    /**
     * The keys in {@code OCTOPUS_API_KEYS}: {@code name=key} or
     * {@code name=key:role1|role2} pairs separated by commas, in their order.
     * Spaces around a name, key or role are dropped, and so are empty
     * entries; a key may hold {@code =} but not {@code ,}, {@code :} or
     * {@code |}. Refused: an entry without a name, an empty key, a key with
     * {@code |}, an empty role, a name used twice and one key under two
     * names. A message never shows a key.
     */
    public static ApiKeys readApiKeysEnv(String value) {
        ApiKeys keys = new ApiKeys(new ArrayList<>(), new LinkedHashMap<>(), new LinkedHashMap<>());
        if (value == null) return keys;
        int i = 0;
        for (String raw : value.split(",", -1)) {
            String entry = raw.trim();
            if (entry.isEmpty()) continue;
            i++;
            int eq = entry.indexOf('=');
            String name = eq < 0 ? "" : entry.substring(0, eq).trim();
            if (name.isEmpty()) {
                throw new IllegalArgumentException(API_KEYS_ENV + ": entry " + i + " has no name; write name=key");
            }
            String rest = entry.substring(eq + 1);
            int colon = rest.indexOf(':');
            String key = (colon < 0 ? rest : rest.substring(0, colon)).trim();
            try {
                if (key.isEmpty()) {
                    throw new IllegalArgumentException("API key " + quote(name) + " is empty");
                }
                if (key.indexOf('|') >= 0) {
                    throw new IllegalArgumentException("API key " + quote(name) + " holds ':' or '|', which are kept for roles");
                }
                List<String> roles = new ArrayList<>();
                if (colon >= 0) {
                    for (String r : rest.substring(colon + 1).split("\\|", -1)) roles.add(checkRole(name, r));
                }
                if (keys.named().containsKey(name)) {
                    throw new IllegalArgumentException("API key " + quote(name) + " is given twice");
                }
                addNamedKey(keys, name, key, roles);
            } catch (IllegalArgumentException e) {
                throw new IllegalArgumentException(API_KEYS_ENV + ": " + e.getMessage());
            }
        }
        return keys;
    }

    /**
     * An API key middleware's {@code cache_seconds} (D31): how long a caller
     * its lookup activity found is remembered, 0 when not given.
     *
     * @throws IllegalArgumentException for anything but a whole number, 0 or more
     */
    public static int cacheSeconds(Map<String, Object> config) {
        Object v = config != null ? config.get("cache_seconds") : null;
        if (v == null) return 0;
        if ((v instanceof Integer || v instanceof Long) && ((Number) v).longValue() >= 0
                && ((Number) v).longValue() <= Integer.MAX_VALUE) {
            return ((Number) v).intValue();
        }
        throw new IllegalArgumentException("cache_seconds must be a whole number of seconds, 0 or more");
    }

    /** A token's roles (D31): its {@code roles} claim, else {@code role}; a list, or one role. */
    public static List<String> rolesFromClaims(Map<String, Object> claims) {
        List<String> out = new ArrayList<>();
        if (claims == null) return out;
        Object r = claims.get("roles");
        if (r == null) r = claims.get("role");
        if (r instanceof List<?> list) {
            for (Object item : list) if (item != null) out.add(item.toString());
        } else if (r != null) {
            out.add(r.toString());
        }
        return out;
    }

    /** The header an API key middleware entry reads (config: first, as the pipeline reads it). */
    static String apiKeyHeader(MiddlewareConfig mc) {
        Map<String, Object> cfg = mc.getConfig() != null ? mc.getConfig() : Map.of();
        if (cfg.get("header_name") != null) return String.valueOf(cfg.get("header_name"));
        if (mc.getHeaderName() != null && !"X-Cache".equals(mc.getHeaderName())) return mc.getHeaderName();
        return "X-API-Key";
    }

    /** The header a JWT middleware entry reads. */
    static String tokenHeader(MiddlewareConfig mc) {
        Map<String, Object> cfg = mc.getConfig() != null ? mc.getConfig() : Map.of();
        if (cfg.get("token_header") != null) return String.valueOf(cfg.get("token_header"));
        return mc.getTokenHeader() != null && !mc.getTokenHeader().isBlank() ? mc.getTokenHeader() : "Authorization";
    }

    static boolean isAudit(MiddlewareConfig mc) {
        String builtin = MiddlewarePipeline.builtinFor(mc.getName());
        if ("ResponseAuditMiddleware".equals(builtin)) return true;
        return builtin == null && "post-request".equalsIgnoreCase(mc.getType())
            && mc.getActivity() != null && !mc.getActivity().isBlank();
    }

    /** Whether a blueprint's {@code auth} is {@code any}. */
    public static boolean authAny(String mode) {
        return mode != null && mode.trim().equalsIgnoreCase("any");
    }

    /**
     * D30's load checks: the top-level {@code auth}, API keys by name, and
     * an audit's {@code fields}.
     *
     * @throws IllegalArgumentException naming the blueprint and the setting
     */
    public static void validateBlueprint(WorkflowBlueprint bp) {
        String auth = bp.getAuth() != null ? bp.getAuth().trim().toLowerCase(Locale.ROOT) : "";
        if (!auth.isEmpty() && !auth.equals("all") && !auth.equals("any")) {
            throw new IllegalArgumentException("blueprint \"" + bp.getWorkflowName() + "\": auth must be all or any, not '"
                + bp.getAuth() + "'");
        }
        if (bp.getMiddlewares() == null) return;
        List<String> credentials = new ArrayList<>(AUDIT_CREDENTIAL_HEADERS);
        for (MiddlewareConfig mc : bp.getMiddlewares()) {
            String builtin = MiddlewarePipeline.builtinFor(mc.getName());
            try {
                if ("ApiKeyAuthMiddleware".equals(builtin)) {
                    parseApiKeys(mc.getConfig());
                    cacheSeconds(mc.getConfig());
                    credentials.add(apiKeyHeader(mc));
                } else if ("BearerAuthAndClaimsMiddleware".equals(builtin)) {
                    credentials.add(tokenHeader(mc));
                }
            } catch (IllegalArgumentException e) {
                throw new IllegalArgumentException("blueprint \"" + bp.getWorkflowName() + "\" middleware \""
                    + mc.getName() + "\": " + e.getMessage(), e);
            }
        }
        for (MiddlewareConfig mc : bp.getMiddlewares()) {
            if (!isAudit(mc)) continue;
            try {
                parseAuditFields(mc.getConfig() != null ? mc.getConfig().get("fields") : null, credentials);
            } catch (IllegalArgumentException e) {
                throw new IllegalArgumentException("blueprint \"" + bp.getWorkflowName() + "\" middleware \""
                    + mc.getName() + "\": " + e.getMessage(), e);
            }
        }
    }

    /**
     * What an audit activity gets: each of the audit's fields under its name,
     * null when the request has no value for it.
     */
    static Map<String, Object> auditPayload(List<AuditField> fields, LiveRequestContext ctx, int statusCode,
                                            double durationMs, String jobId) {
        Map<String, Object> out = new LinkedHashMap<>();
        for (AuditField f : fields) {
            Object v = switch (f.kind()) {
                case "claim" -> ctx.getAuthClaims() != null ? ctx.getAuthClaims().get(f.key()) : null;
                case "header" -> blankToNull(header(ctx, f.key()));
                case "query" -> blankToNull(ctx.getQueryParams().get(f.key()));
                default -> switch (f.key()) {
                    case "job_id" -> jobId;
                    case "route" -> ctx.getPath();
                    case "method" -> ctx.getMethod();
                    case "status_code" -> statusCode;
                    case "duration_ms" -> durationMs;
                    case "client_ip" -> blankToNull(ctx.getClientIp());
                    case "auth" -> ctx.getAuth();
                    case "client_id" -> ctx.getClientId();
                    case "user_id" -> ctx.getUserId();
                    case "roles" -> ctx.getRoles();
                    default -> null;
                };
            };
            out.put(f.key(), v);
        }
        return out;
    }

    /** A request header, matched case-insensitively. */
    static String header(LiveRequestContext ctx, String name) {
        String v = ctx.getHeaders().get(name);
        if (v == null) v = ctx.getHeaders().get(name.toLowerCase(Locale.ROOT));
        if (v == null) {
            for (Map.Entry<String, String> e : ctx.getHeaders().entrySet()) {
                if (e.getKey().equalsIgnoreCase(name)) return e.getValue();
            }
        }
        return v;
    }

    private static String blankToNull(String s) {
        return s == null || s.isEmpty() ? null : s;
    }
}
