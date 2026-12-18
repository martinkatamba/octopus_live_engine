package io.octopus.live.domain.services.middleware;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * The engine's check that someone authenticated (D30). It runs after the
 * last auth middleware of a blueprint with {@code auth: any}. On a path at
 * least one of them covers, it refuses a request with two credentials (400)
 * and, unless every covering middleware allows anonymous callers, a request
 * no middleware recorded a caller for (401 UserNotAuthenticated, naming what
 * the path accepts). Nobody declares it; its refusals follow the auth
 * middlewares' {@code exceptions}.
 */
public class AuthCheckMiddleware extends LiveMiddleware {
    /** The check's name in the pipeline. */
    public static final String NAME = "octopus:auth_check";

    /**
     * What an auth middleware covers. {@code credential} is what a caller
     * sends it ("an X-API-Key header"); {@code header} is where it comes,
     * null when unknown (a middleware added in code as auth).
     */
    public record Cover(List<String> excludes, List<String> includes, boolean allowAnonymous,
                        String credential, String header) {}

    private final List<Cover> covers;

    public AuthCheckMiddleware(List<Cover> covers) {
        super(NAME);
        this.covers = List.copyOf(covers);
    }

    public List<Cover> getCovers() { return covers; }

    /**
     * What {@code mw} covers as an auth middleware, or null when it isn't one.
     * {@code codeAuth} maps the names of middleware added in code as auth to
     * what a caller sends them.
     */
    public static Cover coverFor(LiveMiddleware mw, Map<String, String> codeAuth) {
        boolean anonymous = Boolean.TRUE.equals(mw.getConfig().get("allow_anonymous"))
            || "true".equalsIgnoreCase(String.valueOf(mw.getConfig().get("allow_anonymous")));
        String credential;
        String header = null;
        if (codeAuth.containsKey(mw.getName())) {
            String c = codeAuth.get(mw.getName());
            credential = c == null || c.isBlank() ? "credentials for " + mw.getName() : c.trim();
        } else if (mw instanceof BearerAuthAndClaimsMiddleware b) {
            header = b.getTokenHeader();
            credential = withArticle(header + " bearer token");
        } else if (mw instanceof ApiKeyAuthMiddleware k) {
            header = k.getHeaderName();
            credential = withArticle(header + " header");
        } else {
            return null;
        }
        return new Cover(mw.getExcludes(), mw.getIncludes(), anonymous, credential, header);
    }

    private static String withArticle(String s) {
        return (!s.isEmpty() && "aeiouxAEIOUX".indexOf(s.charAt(0)) >= 0 ? "an " : "a ") + s;
    }

    private static String either(List<String> items) {
        if (items.size() <= 1) return String.join("", items);
        return String.join(", ", items.subList(0, items.size() - 1)) + " or " + items.get(items.size() - 1);
    }

    @Override
    public boolean shouldSkip(String path) {
        return false; // each auth middleware's includes and excludes decide
    }

    @Override
    public void process(LiveRequestContext ctx) throws OctopusMiddlewareException {
        List<Cover> covering = new ArrayList<>();
        for (Cover c : covers) {
            if (!RouteMatcher.shouldSkip(ctx.getPath(), c.excludes(), c.includes())) covering.add(c);
        }
        if (covering.isEmpty()) return;

        List<String> presented = new ArrayList<>();
        List<String> seen = new ArrayList<>();
        for (Cover c : covering) {
            if (c.header() == null || c.header().isBlank()) continue;
            String h = c.header().toLowerCase(Locale.ROOT);
            String v = Caller.header(ctx, c.header());
            if (!seen.contains(h) && v != null && !v.isBlank()) {
                seen.add(h);
                presented.add(c.credential());
            }
        }
        if (presented.size() > 1) {
            throw new BadRequestException("Send one credential, not several: this request has " + String.join(" and ", presented));
        }
        if (covering.stream().allMatch(Cover::allowAnonymous) || ctx.getAuth() != null) return;
        List<String> accepted = new ArrayList<>();
        for (Cover c : covering) {
            if (!accepted.contains(c.credential())) accepted.add(c.credential());
        }
        throw new UserNotAuthenticatedException("Authentication required: send " + either(accepted));
    }
}
