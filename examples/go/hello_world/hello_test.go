package main

import (
	"bytes"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func post(t *testing.T, body string) *httptest.ResponseRecorder {
	t.Helper()
	r := newEngine().GetGinEngine()
	w := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/api/v1/hello", bytes.NewBufferString(body))
	req.Header.Set("Content-Type", "application/json")
	r.ServeHTTP(w, req)
	return w
}

func TestHello(t *testing.T) {
	w := post(t, `{"name": "ada"}`)
	if w.Code != 200 || !strings.Contains(w.Body.String(), "Hello, Ada!") {
		t.Fatalf("%d %s", w.Code, w.Body)
	}
}

func TestHelloVip(t *testing.T) {
	w := post(t, `{"name": "ada", "vip": true}`)
	if w.Code != 200 || !strings.Contains(w.Body.String(), "Welcome back, Ada!") {
		t.Fatalf("%d %s", w.Code, w.Body)
	}
}

func TestNoNameIsA400(t *testing.T) {
	w := post(t, `{}`)
	if w.Code != 400 || !strings.Contains(w.Body.String(), "Tell us your name") {
		t.Fatalf("%d %s", w.Code, w.Body)
	}
}
