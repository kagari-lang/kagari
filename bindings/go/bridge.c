#include "bridge.h"
#include "_cgo_export.h"

void kg_drop(void *p) {
    if (p) {
        kgGoDrop(*(uintptr_t *)p);
        free(p);
    }
}

void kg_wake(void *p) { kgGoWake(*(uintptr_t *)p); }

KagariStatus kg_fn(void *p, KagariNativeCtx *ctx, const KagariVal *args, size_t n,
                   KagariVal *out, KagariError **err) {
    (void)err;
    return kgGoFn(*(uintptr_t *)p, (kg_id)ctx, n ? (KagariVal *)args : NULL, n, out);
}

KagariStatus kg_pending(void *p, const KagariVal *args, size_t n, const KagariCancel *cancel,
                        KagariCompleter *done, KagariError **err) {
    (void)err;
    return kgGoPending(*(uintptr_t *)p, n ? (KagariVal *)args : NULL, n, (KagariCancel *)cancel, done);
}

KagariStatus kg_visit(void *p, const void *read, void *write, size_t n) {
    return kgGoVisit(*(uintptr_t *)p, n ? (write ? write : (void *)read) : NULL, n);
}

// The ABI supplies only the receiver, no member userdata. Index into that
// receiver's immutable schema, never a global per-installation registry.
#define MEMBER(i) \
    static KagariStatus get_##i(const void *p, KagariVal *out) { \
        return kgGoGet(*(const uintptr_t *)p, i, out); \
    } \
    static KagariStatus prepare_##i(const void *p, KagariVal v, void **out) { \
        return kgGoPrepare(*(const uintptr_t *)p, i, &v, out); \
    } \
    static KagariStatus invoke_##i(void *p, const KagariVal *args, size_t n, KagariVal *out) { \
        return kgGoMethod(*(uintptr_t *)p, i, n ? (KagariVal *)args : NULL, n, out); \
    }
#define ROW(M, x) M(x##0) M(x##1) M(x##2) M(x##3) M(x##4) M(x##5) M(x##6) M(x##7) \
                  M(x##8) M(x##9) M(x##a) M(x##b) M(x##c) M(x##d) M(x##e) M(x##f)
#define MEMBERS(M) ROW(M, 0x0) ROW(M, 0x1) ROW(M, 0x2) ROW(M, 0x3) ROW(M, 0x4) ROW(M, 0x5) ROW(M, 0x6) ROW(M, 0x7) \
                   ROW(M, 0x8) ROW(M, 0x9) ROW(M, 0xa) ROW(M, 0xb) ROW(M, 0xc) ROW(M, 0xd) ROW(M, 0xe) ROW(M, 0xf)
MEMBERS(MEMBER)
#define ENTRY(i) {get_##i, prepare_##i, invoke_##i},
static const struct {
    KagariHostGetFn get;
    KagariHostPrepareFn prepare;
    KagariHostMethodFn invoke;
} members[] = { MEMBERS(ENTRY) };

static void commit(void *p, void *prepared) {
    kgGoCommit(*(uintptr_t *)p, *(uintptr_t *)prepared);
}

bool kg_field(KagariFieldDesc *d, size_t i, bool writable) {
    if (i >= sizeof members / sizeof *members) return false;
    d->get = members[i].get;
    if (writable) {
        d->prepare = members[i].prepare;
        d->commit = commit;
        d->drop_prepared = kg_drop;
    }
    return true;
}

bool kg_method(KagariHostMethodDesc *d, size_t i) {
    if (i >= sizeof members / sizeof *members) return false;
    d->invoke = members[i].invoke;
    return true;
}
