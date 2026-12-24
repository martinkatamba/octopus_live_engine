package io.octopus.live.domain.services.middleware;

import io.octopus.live.domain.models.MiddlewareConfig;
import io.octopus.live.domain.ports.IActivityExecutor;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

public class MiddlewarePipeline {
    private final List<LiveMiddleware> middlewares = new ArrayList<>();
    private final IActivityExecutor activityExecutor;
    private final io.octopus.live.domain.ports.IAsyncActivityDispatcher asyncDispatcher;

    public MiddlewarePipeline(IActivityExecutor activityExecutor) {
        this(activityExecutor, null);
    }

    public MiddlewarePipeline(IActivityExecutor activityExecutor, io.octopus.live.domain.ports.IAsyncActivityDispatcher asyncDispatcher) {
        this.activityExecutor = activityExecutor;
        this.asyncDispatcher = asyncDispatcher;
    }

    public void addMiddleware(LiveMiddleware middleware) {
        if (middleware != null) {
            middleware.setActivityExecutor(activityExecutor);
            middleware.setAsyncDispatcher(asyncDispatcher);
            middlewares.add(middleware);
        }
    }

    public void buildFromBlueprintConfigs(List<MiddlewareConfig> configs) {
        buildFromBlueprintConfigs(configs, "");
    }

    /** The blueprint's middlewares; {@code authMode} is its top-level {@code auth} (D30). */
    public void buildFromBlueprintConfigs(List<MiddlewareConfig> configs, String authMode) {
        if (configs == null || configs.isEmpty()) return;

        for (MiddlewareConfig mc : configs) {
            String name = mc.getName() != null ? mc.getName() : "";

            // The built-in this name means, as the core reads names (up to
            // 4.0.0 Java matched parts of names, so `rate_limit` found nothing
            // and any name containing "cache" became the Redis cache).
            String builtin = builtinFor(name);
            if (builtin == null && "post-request".equalsIgnoreCase(mc.getType())
                    && mc.getActivity() != null && !mc.getActivity().isBlank()) {
                builtin = "ResponseAuditMiddleware"; // a post-request activity, as on the core
            }
            if (builtin == null) {
                if (name.isBlank()) continue; // no name and nothing to run
                builtin = "";
            }

            LiveMiddleware mw = null;
            if (builtin.equals("IpWhitelistMiddleware")) {
                IpWhitelistMiddleware ipMw = new IpWhitelistMiddleware();
                ipMw.setAllowedIps(stringList(mc, mc.getAllowedIps(), "allowed_ips", "whitelist"));
                ipMw.setBlockedIps(stringList(mc, mc.getBlockedIps(), "blocked_ips", "blacklist"));
                mw = ipMw;
            } else if (builtin.equals("RoleAuthorizationMiddleware")) {
                // The core's names and config keys: required_roles, roles_header.
                RoleAuthorizationMiddleware roleMw = new RoleAuthorizationMiddleware();
                Map<String, Object> cfg = mc.getConfig() != null ? mc.getConfig() : Map.of();
                Set<String> roles = new HashSet<>();
                if (cfg.get("required_roles") instanceof List<?> list) {
                    for (Object o : list) if (o != null && !String.valueOf(o).isBlank()) roles.add(String.valueOf(o));
                } else if (cfg.get("required_roles") != null) {
                    roles.add(String.valueOf(cfg.get("required_roles")));
                }
                roleMw.setRequiredRoles(roles);
                if (cfg.get("roles_header") != null) roleMw.setRolesHeader(String.valueOf(cfg.get("roles_header")));
                mw = roleMw;
            } else if (builtin.equals("BearerAuthAndClaimsMiddleware")) {
                BearerAuthAndClaimsMiddleware jwtMw = new BearerAuthAndClaimsMiddleware();
                String tokenHeader = string(mc, mc.getTokenHeader(), "token_header");
                if (tokenHeader != null && !tokenHeader.isBlank()) {
                    jwtMw.setTokenHeader(tokenHeader);
                }
                jwtMw.setClaimsToInject(stringList(mc, mc.getClaimsToInject(), "claims_to_inject"));
                Object jwtSecret = mc.getConfig() != null ? mc.getConfig().get("jwt_secret") : null;
                if (jwtSecret != null && !String.valueOf(jwtSecret).isBlank()) jwtMw.setJwtSecret(String.valueOf(jwtSecret));
                mw = jwtMw;
            } else if (builtin.equals("RateLimitMiddleware")) {
                RateLimitMiddleware rlMw = new RateLimitMiddleware();
                rlMw.setLimit(integer(mc, mc.getLimit(), "limit", "default_limit"));
                rlMw.setWindowSeconds(integer(mc, mc.getWindowSeconds(), "window_seconds", "window"));
                String keyBy = string(mc, mc.getKeyBy(), "key_by");
                if (keyBy != null) rlMw.setKeyBy(keyBy);
                rlMw.setTierLimits(tierLimits(mc));
                mw = rlMw;
            } else if (builtin.equals("CorrelationIdMiddleware")) {
                CorrelationIdMiddleware cMw = new CorrelationIdMiddleware();
                Object hdr = mc.getConfig() != null ? mc.getConfig().get("header_name") : null;
                if (hdr != null) cMw.setHeaderName(String.valueOf(hdr));
                mw = cMw;
            } else if (builtin.equals("ApiKeyAuthMiddleware")) {
                ApiKeyAuthMiddleware akMw = new ApiKeyAuthMiddleware();
                Map<String, Object> cfg = mc.getConfig() != null ? mc.getConfig() : Map.of();
                // A list, or a map from a name to a key (D30); checked when the blueprint loaded.
                Caller.ApiKeys keys = Caller.parseApiKeys(cfg);
                akMw.setValidKeys(new HashSet<>(keys.listed()));
                akMw.setNamedKeys(keys.named());
                // Roles on named keys, and the lookup activity (D31).
                akMw.setKeyRoles(keys.roles());
                akMw.setLookupActivity(mc.getActivity());
                akMw.setCacheSeconds(Caller.cacheSeconds(cfg));
                // A top-level header_name lands in the cache header field (default X-Cache), so check config: first.
                if (cfg.get("header_name") != null) {
                    akMw.setHeaderName(String.valueOf(cfg.get("header_name")));
                } else if (mc.getHeaderName() != null && !"X-Cache".equals(mc.getHeaderName())) {
                    akMw.setHeaderName(mc.getHeaderName());
                }
                mw = akMw;
            } else if (builtin.equals("RedisCacheMiddleware")) {
                RedisCacheMiddleware rcMw = new RedisCacheMiddleware();
                int ttl = integer(mc, mc.getTtlSeconds(), "ttl_seconds", "ttl");
                if (ttl > 0) rcMw.setTtlSeconds(ttl);
                List<String> keyStrategy = stringList(mc, mc.getKeyStrategy(), "key_strategy");
                if (keyStrategy != null && !keyStrategy.isEmpty()) rcMw.setKeyStrategy(keyStrategy);
                List<String> methods = stringList(mc, mc.getMethods(), "methods");
                if (methods != null && !methods.isEmpty()) rcMw.setMethods(methods);
                String cacheHeader = string(mc, mc.getHeaderName(), "header_name");
                if (cacheHeader != null && !cacheHeader.isBlank()) rcMw.setHeaderName(cacheHeader);
                String prefix = string(mc, mc.getPrefix(), "prefix");
                if (prefix != null && !prefix.isBlank()) rcMw.setPrefix(prefix);
                rcMw.setCacheControlHeaders(bool(mc, mc.isCacheControlHeaders(), "cache_control_headers"));
                String redisUrl = string(mc, mc.getRedisUrl(), "redis_url", "dsn");
                if (redisUrl != null && !redisUrl.isBlank()) rcMw.setRedisUrl(redisUrl);
                mw = rcMw;
            } else if (builtin.equals("PayloadValidationMiddleware")) {
                PayloadValidationMiddleware pvMw = new PayloadValidationMiddleware();
                long maxSize = mc.getMaxBodySizeBytes();
                if (maxSize <= 0 && mc.getConfig() != null) {
                    Object maxSizeObj = mc.getConfig().get("max_body_size_bytes");
                    if (maxSizeObj == null) maxSizeObj = mc.getConfig().get("max_size");
                    if (maxSizeObj instanceof Number n) maxSize = n.longValue();
                }
                pvMw.setMaxBodySizeBytes(maxSize);

                List<String> reqHdrs = mc.getRequiredHeaders();
                if ((reqHdrs == null || reqHdrs.isEmpty()) && mc.getConfig() != null) {
                    Object reqHdrsObj = mc.getConfig().get("required_headers");
                    if (reqHdrsObj instanceof List<?> list) {
                        reqHdrs = new ArrayList<>();
                        for (Object o : list) if (o != null) reqHdrs.add(String.valueOf(o));
                    }
                }
                pvMw.setRequiredHeaders(reqHdrs != null ? reqHdrs : new ArrayList<>());

                List<String> reqFields = mc.getRequiredFields();
                Map<String, List<String>> reqFieldsMap = mc.getRequiredFieldsMap();
                if ((reqFields == null || reqFields.isEmpty()) && (reqFieldsMap == null || reqFieldsMap.isEmpty()) && mc.getConfig() != null) {
                    Object reqFieldsObj = mc.getConfig().get("required_fields");
                    if (reqFieldsObj instanceof List<?> list) {
                        reqFields = new ArrayList<>();
                        for (Object o : list) if (o != null) reqFields.add(String.valueOf(o));
                    } else if (reqFieldsObj instanceof Map<?, ?> map) {
                        reqFieldsMap = new HashMap<>();
                        for (Map.Entry<?, ?> entry : map.entrySet()) {
                            String k = String.valueOf(entry.getKey());
                            List<String> fl = new ArrayList<>();
                            if (entry.getValue() instanceof List<?> l) {
                                for (Object o : l) if (o != null) fl.add(String.valueOf(o));
                            } else if (entry.getValue() != null) {
                                fl.add(String.valueOf(entry.getValue()));
                            }
                            reqFieldsMap.put(k, fl);
                        }
                    }
                }
                pvMw.setRequiredFields(reqFields != null ? reqFields : new ArrayList<>());
                pvMw.setRequiredFieldsMap(reqFieldsMap != null ? reqFieldsMap : new HashMap<>());
                mw = pvMw;
            } else if (builtin.equals("ResponseAuditMiddleware")) {
                ResponseAuditMiddleware raMw = new ResponseAuditMiddleware();
                if (mc.getActivity() != null) raMw.setActivity(mc.getActivity());
                raMw.setAsync(mc.isAsync());
                mw = raMw;
            } else {
                // A name the core doesn't know: it checks nothing. Its
                // exceptions still map errors (they're read from the
                // blueprint), so it stays, but say so.
                System.err.println("⚠️ [MIDDLEWARE] '" + name + "' is not a built-in middleware, so it checks nothing."
                    + " Check the spelling (see \"Built-in middlewares\" in the blueprint reference),"
                    + " or add your own with LiveEngine.addMiddleware().");
                final String mwName = name;
                mw = new LiveMiddleware(mwName) {
                    @Override
                    public void process(LiveRequestContext ctx) throws OctopusMiddlewareException {}
                };
            }

            if (mw != null) {
                // The audit runs after the response, whatever type the entry
                // gives; up to 4.0.0 the entry's default (pre-request) replaced
                // its own, so an audit without `type: post-request` never ran.
                if (mc.getType() != null && !(mw instanceof ResponseAuditMiddleware)) {
                    mw.setType(mc.getType());
                }
                if (mc.getActivity() != null) {
                    mw.setActivity(mc.getActivity());
                }
                mw.setAsync(mc.isAsync());
                mw.setExcludes(mc.getExcludes());
                mw.setIncludes(mc.getIncludes());
                mw.setExceptions(mc.getExceptions());
                mw.setConfig(mc.getConfig());
                mw.setAuthMode(authMode);
                mw.setActivityExecutor(activityExecutor);
                mw.setAsyncDispatcher(asyncDispatcher);
                middlewares.add(mw);
            }
        }
    }

    /**
     * Under {@code auth: any}, adds the engine's check that someone
     * authenticated after the last auth middleware (D30): a built-in one,
     * or one added in code as auth ({@code codeAuth}, name to what a caller
     * sends it). Its refusals follow the auth middlewares' exceptions.
     */
    public void addAuthCheck(String authMode, Map<String, String> codeAuth) {
        if (!Caller.authAny(authMode)) return;
        int last = -1;
        List<AuthCheckMiddleware.Cover> covers = new ArrayList<>();
        List<io.octopus.live.domain.models.MiddlewareExceptionConfig> exceptions = new ArrayList<>();
        for (int i = 0; i < middlewares.size(); i++) {
            LiveMiddleware mw = middlewares.get(i);
            AuthCheckMiddleware.Cover cover = AuthCheckMiddleware.coverFor(mw, codeAuth);
            if (cover == null) continue;
            last = i;
            covers.add(cover);
            exceptions.addAll(mw.getExceptions());
        }
        if (covers.isEmpty()) return;
        AuthCheckMiddleware check = new AuthCheckMiddleware(covers);
        check.setExceptions(exceptions);
        check.setActivityExecutor(activityExecutor);
        check.setAsyncDispatcher(asyncDispatcher);
        middlewares.add(last + 1, check);
    }

    public List<LiveMiddleware> getMiddlewares() {
        return java.util.Collections.unmodifiableList(middlewares);
    }

    public void process(LiveRequestContext ctx) throws OctopusMiddlewareException {
        processPre(ctx);
    }

    public void processPre(LiveRequestContext ctx) throws OctopusMiddlewareException {
        for (LiveMiddleware mw : middlewares) {
            if ("post-request".equalsIgnoreCase(mw.getType())) {
                continue;
            }
            try {
                mw.process(ctx);
                if (ctx.isShortCircuited()) {
                    return;
                }
            } catch (OctopusMiddlewareException exc) {
                // As the middleware's exceptions entry answers it, and its
                // activity sees that answer, as in the core.
                OctopusMiddlewareException answered = mw.answered(exc);
                mw.handleException(ctx, answered);
                throw answered;
            }
        }
    }

    public void processPost(LiveRequestContext ctx, Object responseData, int statusCode, double durationMs, io.octopus.live.domain.models.ExecutionState state) {
        for (LiveMiddleware mw : middlewares) {
            if ("post-request".equalsIgnoreCase(mw.getType()) || mw instanceof RedisCacheMiddleware) {
                try {
                    mw.processPost(ctx, responseData, statusCode, durationMs, state);
                } catch (Exception e) {
                    System.err.println("⚠️ [POST-MIDDLEWARE] Error in " + mw.getName() + ": " + e.getMessage());
                }
            }
        }
    }

    /** The names the core gives RoleAuthorizationMiddleware. */
    static boolean isRoleAuthorization(String name) {
        return "RoleAuthorizationMiddleware".equals(builtinFor(name));
    }

    /**
     * The built-in middlewares' names and aliases, as the core accepts them
     * ("Built-in middlewares" in docs/blueprint-reference.md), keyed as
     * {@link #nameKey} gives them, each with its built-in's name.
     */
    private static final Map<String, String> BUILTIN_NAMES = new HashMap<>();
    static {
        builtin("BearerAuthAndClaimsMiddleware", "bearerauthandclaimsmiddleware", "bearerauth", "bearerauthandclaims",
            "jwtauthmiddleware", "jwtauth");
        builtin("ApiKeyAuthMiddleware", "apikeyauthmiddleware", "apikeyauth", "apikey", "apikeyauthmw");
        builtin("RoleAuthorizationMiddleware", "roleauthorizationmiddleware", "roleauthorization", "rbacmiddleware", "rbac");
        builtin("RateLimitMiddleware", "ratelimitmiddleware", "ratelimit", "ratelimiter");
        builtin("IpWhitelistMiddleware", "ipwhitelistmiddleware", "ipwhitelist", "ipfilter", "ipfiltermiddleware");
        builtin("PayloadValidationMiddleware", "payloadvalidationmiddleware", "payloadvalidation", "badrequestmiddleware",
            "badrequest", "validationmiddleware", "validation", "inputvalidationmiddleware", "inputvalidation");
        builtin("CorrelationIdMiddleware", "correlationidmiddleware", "correlationid", "requestidmiddleware", "requestid");
        builtin("RedisCacheMiddleware", "rediscachemiddleware", "rediscache", "cachemiddleware", "cache");
        builtin("ResponseAuditMiddleware", "responseauditmiddleware", "responseaudit", "auditlogmiddleware", "auditmiddleware");
    }

    private static void builtin(String name, String... keys) {
        for (String k : keys) BUILTIN_NAMES.put(k, name);
    }

    /** A middleware name as the core compares it: case-insensitive, with `_` and `-` ignored. */
    static String nameKey(String name) {
        return name == null ? "" : name.trim().toLowerCase(java.util.Locale.ROOT).replace("_", "").replace("-", "");
    }

    /** The built-in a blueprint's middleware name means, or null when it means none. */
    public static String builtinFor(String name) {
        return BUILTIN_NAMES.get(nameKey(name));
    }

    // A setting may sit beside the entry's name or under `config:` (where
    // it wins, as in the other SDKs); up to 4.0.0 Java read the typed ones,
    // such as `limit`, only beside the name.
    private static Object setting(MiddlewareConfig mc, String... keys) {
        Map<String, Object> cfg = mc.getConfig();
        if (cfg == null) return null;
        for (String k : keys) {
            if (cfg.get(k) != null) return cfg.get(k);
        }
        return null;
    }

    /**
     * "Quota: &lt;limit&gt; req/&lt;window&gt;s" for the first rate limit
     * middleware in {@code configs}, read as it's built, as the refusal's own
     * detail says it; "Quota exceeded" without one. The visualizer's label
     * was fixed at "60 req/min" (the tutorial's 29).
     */
    public static String rateLimitQuota(List<MiddlewareConfig> configs) {
        if (configs != null) {
            for (MiddlewareConfig mc : configs) {
                if (mc != null && "RateLimitMiddleware".equals(builtinFor(mc.getName()))) {
                    int limit = integer(mc, mc.getLimit(), "limit", "default_limit");
                    int window = integer(mc, mc.getWindowSeconds(), "window_seconds", "window");
                    return "Quota: " + (limit > 0 ? limit : 60) + " req/" + (window > 0 ? window : 60) + "s";
                }
            }
        }
        return "Quota exceeded";
    }

    private static int integer(MiddlewareConfig mc, int typed, String... keys) {
        Object v = setting(mc, keys);
        if (v instanceof Number n) return n.intValue();
        if (v != null) {
            try {
                return Integer.parseInt(String.valueOf(v).trim());
            } catch (NumberFormatException ignored) {
                // fall back to the typed value
            }
        }
        return typed;
    }

    private static String string(MiddlewareConfig mc, String typed, String... keys) {
        Object v = setting(mc, keys);
        return v != null ? String.valueOf(v) : typed;
    }

    private static boolean bool(MiddlewareConfig mc, boolean typed, String... keys) {
        Object v = setting(mc, keys);
        if (v instanceof Boolean b) return b;
        if (v != null) return Boolean.parseBoolean(String.valueOf(v));
        return typed;
    }

    private static List<String> stringList(MiddlewareConfig mc, List<String> typed, String... keys) {
        Object v = setting(mc, keys);
        if (v instanceof List<?> list) {
            List<String> out = new ArrayList<>();
            for (Object o : list) if (o != null) out.add(String.valueOf(o));
            return out;
        }
        if (v != null) return new ArrayList<>(List.of(String.valueOf(v)));
        return typed;
    }

    private static Map<String, Integer> tierLimits(MiddlewareConfig mc) {
        Object v = setting(mc, "tier_limits");
        if (v instanceof Map<?, ?> map) {
            Map<String, Integer> out = new HashMap<>();
            for (Map.Entry<?, ?> e : map.entrySet()) {
                if (e.getValue() instanceof Number n) out.put(String.valueOf(e.getKey()), n.intValue());
            }
            return out;
        }
        return mc.getTierLimits();
    }
}
