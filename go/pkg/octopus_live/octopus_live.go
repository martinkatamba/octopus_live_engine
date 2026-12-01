// Package octopus_live runs OCTOPUS YAML workflow blueprints inside your
// process, behind a Gin router: no Temporal server, worker or queue.
//
// A blueprint declares routes and their steps; each step names an activity,
// a Go function registered with RegisterActivity that takes the job's data
// so far and returns a map, which is merged into it:
//
//	engine := octopus_live.NewLiveEngine()
//	engine.RegisterActivity("Greeting", func(ctx context.Context, in map[string]interface{}) (map[string]interface{}, error) {
//		return map[string]interface{}{"message": fmt.Sprintf("Hello, %v!", in["name"])}, nil
//	})
//	if err := engine.LoadBlueprintFile("hello_world.yaml"); err != nil {
//		log.Fatal(err)
//	}
//	log.Fatal(engine.GetGinEngine().Run("127.0.0.1:8001")) // your routes, the visualizer and the job history
//
// The visualizer is at /visualizer. The README and a complete hello-world
// example are at https://github.com/martinkatamba/octopus_live_engine/tree/main/go.
package octopus_live

import (
	"os"

	"github.com/gin-gonic/gin"
	"github.com/martinkatamba/octopus_live_engine/go/pkg"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/ports"
	"gopkg.in/yaml.v3"
)

type OctopusLiveEngine struct {
	*pkg.OctopusLiveEngine
	ginEngine *gin.Engine
}

func NewLiveEngine(apiKey ...string) *OctopusLiveEngine {
	key := ""
	if len(apiKey) > 0 {
		key = apiKey[0]
	}
	base := pkg.NewOctopusLiveEngine(key)

	return &OctopusLiveEngine{
		OctopusLiveEngine: base,
	}
}

func (e *OctopusLiveEngine) LoadBlueprintFile(filePath string) error {
	data, err := os.ReadFile(filePath)
	if err != nil {
		return err
	}
	var bp models.WorkflowBlueprint
	if err := yaml.Unmarshal(data, &bp); err != nil {
		return err
	}
	return e.RegisterBlueprint(&bp)
}

func (e *OctopusLiveEngine) GetGinEngine() *gin.Engine {
	if e.ginEngine == nil {
		e.ginEngine = gin.Default()
		e.MountRoutes(e.ginEngine)
	}
	return e.ginEngine
}

func (e *OctopusLiveEngine) RegisterActivityFunc(name string, handler ports.ActivityFunc) {
	e.RegisterActivity(name, handler)
}
