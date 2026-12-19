package services

import (
	"fmt"
	"strings"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
)

// --- Role Authorization Middleware ---

// RoleAuthorizationMiddleware lets a request through only if the caller has
// one of RequiredRoles, as the core's does (decision D11). The roles are those
// the auth middleware before it recorded (D31): a verified token's "roles"
// (or else "role"), or an API key's. A caller someone authenticated has no
// others. For a request nobody authenticated, RolesHeader (comma-separated)
// counts only when TrustRolesHeader is set, as it is when a blueprint gives
// roles_header: the caller can set that header, so name it only behind a
// gateway that sets it and strips the client's. Roles match exactly.
//
// It replaces allowed_initiator_roles, which every engine refuses.
type RoleAuthorizationMiddleware struct {
	RequiredRoles []string
	RolesHeader   string
	// TrustRolesHeader makes RolesHeader count for a request nobody
	// authenticated (D31).
	TrustRolesHeader bool
	Excludes         []string
	Includes         []string
	Exceptions       []models.MiddlewareExceptionConfig
	ActivityExecutor ports.IActivityExecutor
	Dispatcher       ports.IAsyncActivityDispatcher
}

func NewRoleAuthorizationMiddleware(requiredRoles []string, rolesHeader string, excludes []string, exceptions []models.MiddlewareExceptionConfig, executor ports.IActivityExecutor, dispatcher ...ports.IAsyncActivityDispatcher) *RoleAuthorizationMiddleware {
	var disp ports.IAsyncActivityDispatcher
	if len(dispatcher) > 0 {
		disp = dispatcher[0]
	}
	if rolesHeader == "" {
		rolesHeader = "X-User-Roles"
	}
	return &RoleAuthorizationMiddleware{
		RequiredRoles:    requiredRoles,
		RolesHeader:      rolesHeader,
		Excludes:         excludes,
		Exceptions:       exceptions,
		ActivityExecutor: executor,
		Dispatcher:       disp,
	}
}

// callerRoles are the roles the auth middleware recorded, else the verified
// claims' (D31). A caller someone authenticated has no others; the roles
// header counts only when trusted and nobody authenticated.
func (m *RoleAuthorizationMiddleware) callerRoles(c *gin.Context) []string {
	if v, exists := c.Get(CallerRoles); exists {
		if roles, ok := v.([]string); ok {
			return roles
		}
	}
	if v, exists := c.Get("auth_claims"); exists {
		claims, _ := v.(map[string]interface{})
		return rolesFromClaims(claims)
	}
	if v, exists := c.Get(CallerAuth); (exists && v != nil) || !m.TrustRolesHeader {
		return nil
	}
	var out []string
	for _, part := range strings.Split(c.GetHeader(m.RolesHeader), ",") {
		if p := strings.TrimSpace(part); p != "" {
			out = append(out, p)
		}
	}
	return out
}

func (m *RoleAuthorizationMiddleware) Handler() gin.HandlerFunc {
	return func(c *gin.Context) {
		if len(m.RequiredRoles) == 0 || DefaultRouteMatcher.ShouldSkip(c.Request.URL.Path, m.Excludes, m.Includes) {
			c.Next()
			return
		}
		roles := m.callerRoles(c)
		for _, required := range m.RequiredRoles {
			for _, role := range roles {
				if role == required {
					c.Next()
					return
				}
			}
		}
		listed := make([]string, len(m.RequiredRoles))
		for i, r := range m.RequiredRoles {
			listed[i] = "'" + r + "'"
		}
		msg := fmt.Sprintf("User lacks required role(s): [%s]", strings.Join(listed, ", "))
		RespondMiddlewareError(c, NewUserNotAuthorized(msg), m.Exceptions, m.ActivityExecutor, m.Dispatcher)
	}
}
