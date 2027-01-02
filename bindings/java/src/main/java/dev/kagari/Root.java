package dev.kagari;

import java.lang.foreign.MemorySegment;
import static java.lang.foreign.ValueLayout.JAVA_LONG;

/** A single actor lease, or a temporary Context argument. A Java reference
 * copy is not another lease; use copy() or Context.retain() respectively. */
public final class Root implements AutoCloseable {
    private final Object owner;
    private final long actorId, slotAndGeneration;
    final int tag;
    boolean closed;

    Root(Object owner, int tag, MemorySegment root) {
        this.owner = owner;
        this.tag = tag;
        actorId = root.get(JAVA_LONG, 0);
        slotAndGeneration = root.get(JAVA_LONG, 8);
    }

    void write(MemorySegment target, Object caller) {
        if (caller != owner || closed) throw KagariException.state("Foreign or expired root");
        target.set(JAVA_LONG, 0, actorId);
        target.set(JAVA_LONG, 8, slotAndGeneration);
    }

    MemorySegment encode(Frame f, Object caller) {
        var root = f.arena.allocate(C.KagariRoot);
        write(root, caller);
        return root;
    }

    private Actor actor() {
        if (owner instanceof Actor a) return a;
        throw KagariException.state("Borrowed root; use its Context");
    }

    public Root copy() { return actor().copy(this); }

    public String string() { return actor().copyString(this); }

    public Object field(String name) { return actor().field(this, name); }

    @Override public void close() { actor().drop(this); }
}
