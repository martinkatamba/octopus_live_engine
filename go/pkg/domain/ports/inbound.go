package ports

import (
	"context"

	"github.com/martinkatamba/octopus_live_engine/go/pkg/domain/models"
)

type ILiveWorkflowUseCase interface {
	ExecuteSync(ctx context.Context, workflowName string, payload map[string]interface{}) (*models.ExecutionState, error)
	InitiateAsync(ctx context.Context, workflowName string, payload map[string]interface{}) (*models.ExecutionState, error)
	StreamEvents(ctx context.Context, jobID string) (<-chan models.LiveEvent, error)
	GetExecutionState(ctx context.Context, jobID string) (*models.ExecutionState, error)
	ListExecutionStates(ctx context.Context, workflowName string, limit int) ([]*models.ExecutionState, error)
}

// IInitiateFromUseCase starts a workflow in the background and records where
// the request came from (POST /initiate's path and method) on the job, as a
// declared route's job records its own.
type IInitiateFromUseCase interface {
	InitiateAsyncFrom(ctx context.Context, workflowName, route, method string, payload map[string]interface{}) (*models.ExecutionState, error)
}

// ISignalUseCase resumes workflows paused at await_signal steps.
type ISignalUseCase interface {
	Signal(ctx context.Context, jobID, name string, data, by map[string]interface{}) (*models.ExecutionState, error)
}

// IWebhookUseCase delivers webhook signals the route has verified (D24):
// it takes the wait of the job the signal names or correlates to and resumes
// the job in the background, or keeps the signal for a job that hasn't
// reached the wait yet. jobID is the job whose wait it took.
type IWebhookUseCase interface {
	DeliverWebhook(ctx context.Context, d models.WebhookDelivery) (outcome models.WebhookOutcome, jobID string, err error)
}

type IVisualizerUseCase interface {
	CompileX6Diagram(ctx context.Context, workflowName string, jobID *string, route *string, method *string) (map[string]interface{}, error)
	ListBlueprints(ctx context.Context) ([]models.WorkflowBlueprint, error)
}
