package io.octopus.live.domain.models;

import com.fasterxml.jackson.annotation.JsonIgnoreProperties;
import com.fasterxml.jackson.annotation.JsonProperty;
import java.util.ArrayList;
import java.util.List;

@JsonIgnoreProperties(ignoreUnknown = true)
public class MaskingConfig {
    private boolean enabled = true;
    private List<String> fields = new ArrayList<>();
    /**
     * Null when not given, so a block without one (a step's, say) doesn't
     * reset a mask_value set elsewhere to the default; the default is
     * {@link WorkflowBlueprint#getMaskConfig}'s (the tutorial's 17).
     */
    @JsonProperty("mask_value")
    private String maskValue;

    public boolean isEnabled() {
        return enabled;
    }

    public void setEnabled(boolean enabled) {
        this.enabled = enabled;
    }

    public List<String> getFields() {
        return fields;
    }

    public void setFields(List<String> fields) {
        this.fields = fields != null ? fields : new ArrayList<>();
    }

    public String getMaskValue() {
        return maskValue;
    }

    public void setMaskValue(String maskValue) {
        this.maskValue = maskValue;
    }
}
