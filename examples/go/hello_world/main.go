// Hello world for the OCTOPUS Live Engine.
//
//	go run .
//
// Then call it, and open the visualizer:
//
//	curl -X POST localhost:8001/api/v1/hello -H 'Content-Type: application/json' -d '{"name": "Ada"}'
//	open http://localhost:8001/visualizer?domain=hello_world
package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"os"
	"strings"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/octopus_live"
)

type payload = map[string]interface{}

// newEngine registers the activities and loads the blueprint.
func newEngine() *octopus_live.OctopusLiveEngine {
	engine := octopus_live.NewLiveEngine()

	// Activities are plain functions: a map in, a map out. The blueprint
	// (hello_world.yaml) names them and decides the order they run in. What
	// each returns is merged into the job's data, so later steps see it.

	engine.RegisterActivity("CheckName", func(ctx context.Context, in payload) (payload, error) {
		name, _ := in["name"].(string)
		name = strings.TrimSpace(name)
		if name == "" {
			return nil, errors.New("name is required")
		}
		return payload{"name": titleCase(name)}, nil
	})

	engine.RegisterActivity("Greeting", func(ctx context.Context, in payload) (payload, error) {
		return payload{"greeting": fmt.Sprintf("Hello, %v!", in["name"])}, nil
	})

	engine.RegisterActivity("VipGreeting", func(ctx context.Context, in payload) (payload, error) {
		return payload{"greeting": fmt.Sprintf("Welcome back, %v! Your usual table is ready.", in["name"])}, nil
	})

	engine.RegisterActivity("Reply", func(ctx context.Context, in payload) (payload, error) {
		return payload{"message": in["greeting"]}, nil
	})

	if err := engine.LoadBlueprintFile("hello_world.yaml"); err != nil {
		log.Fatalf("hello_world.yaml: %v", err)
	}
	return engine
}

// titleCase turns "ada lovelace" into "Ada Lovelace".
func titleCase(s string) string {
	words := strings.Fields(strings.ToLower(s))
	for i, w := range words {
		words[i] = strings.ToUpper(w[:1]) + w[1:]
	}
	return strings.Join(words, " ")
}

func main() {
	port := os.Getenv("PORT")
	if port == "" {
		port = "8001"
	}
	// Your declared routes, plus the visualizer and job history.
	r := newEngine().GetGinEngine()
	fmt.Printf("Listening on http://localhost:%s; the visualizer is at /visualizer?domain=hello_world\n", port)
	if err := r.Run("127.0.0.1:" + port); err != nil {
		log.Fatal(err)
	}
}
