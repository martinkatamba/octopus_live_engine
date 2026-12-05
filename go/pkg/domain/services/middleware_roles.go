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
// one of RequiredRoles, as the core's does (decision D11). The roles come from
// the verified claims a BearerAuthAndClaimsMiddleware set before it (their
// "roles", or else "role"), or, for a request with no claims, from RolesHeader
// (default X-User-Roles, comma-separated). The caller can set that header, so
// rely on it only behind a gateway that sets it. Roles match exactly.
//
// It replaces allowed_initiator_roles, which every engine refuses.
type RoleAuthorizationMiddleware struct {
	RequiredRoles    []string
	RolesHeader      string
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

// callerRoles are the verified claims' roles when the request has claims,
// and otherwise the roles header's.
func (m *RoleAuthorizationMiddleware) callerRoles(c *gin.Context) []string {
	if v, exists := c.Get("auth_claims"); exists {
		claims, _ := v.(map[string]interface{})
		r, ok := claims["roles"]
		if !ok || r == nil {
			r = claims["role"]
		}
		switch roles := r.(type) {
		case nil:
			return nil
		case []interface{}:
			out := make([]string, 0, len(roles))
			for _, item := range roles {
				if item != nil {
					out = append(out, fmt.Sprint(item))
				}
			}
			return out
		case []string:
			return roles
		default:
			return []string{fmt.Sprint(roles)}
		}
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
