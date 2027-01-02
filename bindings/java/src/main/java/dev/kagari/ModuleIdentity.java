package dev.kagari;

import java.util.List;
import java.util.Objects;

/** Package IDs are opaque; a package root has zero segments. */
public record ModuleIdentity(String packageId, List<String> segments) {
    public ModuleIdentity {
        Objects.requireNonNull(packageId);
        segments = List.copyOf(segments);
    }

    public ModuleIdentity(String packageId, String... segments) { this(packageId, List.of(segments)); }
}
