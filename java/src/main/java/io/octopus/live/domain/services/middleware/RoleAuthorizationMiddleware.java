package io.octopus.live.domain.services.middleware;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

/**
 * Lets a request through only if the caller has one of {@code requiredRoles}.
 * The roles are those the auth middleware before it recorded (D31): a
 * verified token's {@code roles} (or {@code role}) claim, or an API key's. A
 * caller someone authenticated has no others. For a request nobody
 * authenticated, {@code rolesHeader} counts only once it was set, as it is
 * when a blueprint gives {@code roles_header}: the caller can set that header,
 * so name it only behind a gateway that sets it and strips the client's.
 * Roles match exactly, as in the core.
 */
public class RoleAuthorizationMiddleware extends LiveMiddleware {
    private Set<String> requiredRoles = new HashSet<>();
    private String rolesHeader = "X-User-Roles";
    private boolean trustRolesHeader = false;

    public RoleAuthorizationMiddleware() {
        super("RoleAuthorizationMiddleware");
    }

    public Set<String> getRequiredRoles() { return requiredRoles; }
    public void setRequiredRoles(Set<String> requiredRoles) { this.requiredRoles = requiredRoles != null ? requiredRoles : new HashSet<>(); }

    public String getRolesHeader() { return rolesHeader; }

    /**
     * Names the header that carries the roles of a request nobody
     * authenticated, and trusts it (D31); null stops trusting any.
     */
    public void setRolesHeader(String rolesHeader) {
        this.trustRolesHeader = rolesHeader != null && !rolesHeader.isBlank();
        this.rolesHeader = trustRolesHeader ? rolesHeader.trim() : "X-User-Roles";
    }

    /** Whether the roles header counts for a request nobody authenticated (D31). */
    public boolean isTrustRolesHeader() { return trustRolesHeader; }

    @Override
    public void process(LiveRequestContext ctx) throws OctopusMiddlewareException {
        if (shouldSkip(ctx.getPath())) {
            return;
        }

        if (requiredRoles == null || requiredRoles.isEmpty()) {
            return;
        }

        boolean matched = false;
        for (String role : callerRoles(ctx)) {
            if (requiredRoles.contains(role)) {
                matched = true;
                break;
            }
        }

        if (!matched) {
            throw new UserNotAuthorizedException("User lacks required role(s): " + requiredRoles);
        }
    }

    /**
     * The caller's roles (D31): those the auth middleware recorded, else the
     * verified claims'. A caller someone authenticated has no others; the
     * roles header counts only when trusted and nobody authenticated.
     */
    public List<String> callerRoles(LiveRequestContext ctx) {
        if (ctx.getRoles() != null) return ctx.getRoles();
        if (ctx.getAuthClaims() != null && !ctx.getAuthClaims().isEmpty()) {
            return Caller.rolesFromClaims(ctx.getAuthClaims());
        }
        List<String> out = new ArrayList<>();
        if (ctx.getAuth() != null || !trustRolesHeader) return out;
        String rawHdr = Caller.header(ctx, rolesHeader);
        if (rawHdr != null) {
            for (String part : rawHdr.split(",")) {
                if (!part.isBlank()) out.add(part.trim());
            }
        }
        return out;
    }
}
