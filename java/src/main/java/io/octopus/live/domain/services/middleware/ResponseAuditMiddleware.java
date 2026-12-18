package io.octopus.live.domain.services.middleware;

import java.util.List;
import java.util.Map;

public class ResponseAuditMiddleware extends LiveMiddleware {
    private List<Caller.AuditField> fields;

    public ResponseAuditMiddleware() {
        super("ResponseAuditMiddleware");
        this.type = "post-request";
        this.activity = "RecordResponseAuditLog";
        this.async = true;
    }

    public ResponseAuditMiddleware(String activity, boolean async) {
        super("ResponseAuditMiddleware");
        this.type = "post-request";
        this.activity = activity != null ? activity : "RecordResponseAuditLog";
        this.async = async;
    }

    /**
     * What the activity gets (D30): {@code fields} from the entry's config,
     * the default set without them. A blueprint's were checked when it loaded.
     */
    @Override
    protected List<Caller.AuditField> auditFields() {
        if (fields == null) {
            fields = Caller.parseAuditFields(config.get("fields"), List.of());
        }
        return fields;
    }

    @Override
    public void setConfig(Map<String, Object> config) {
        super.setConfig(config);
        fields = null;
    }

    @Override
    public void process(LiveRequestContext ctx) {
        // Post-request middleware: pre-request phase is a no-op
    }
}
