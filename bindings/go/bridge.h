#ifndef KAGARI_GO_H
#define KAGARI_GO_H
#include <kagari.h>

// Runtime, task and context are opaque integer IDs, possibly as small as 1.
// Never put them in GC-scanned pointer slots, even in cgo callback arguments.
typedef uintptr_t kg_id;
void kg_drop(void *);
void kg_wake(void *);
KagariStatus kg_fn(void *, KagariNativeCtx *, const KagariVal *, size_t, KagariVal *, KagariError **);
KagariStatus kg_pending(void *, const KagariVal *, size_t, const KagariCancel *, KagariCompleter *, KagariError **);
KagariStatus kg_visit(void *, const void *, void *, size_t);
bool kg_field(KagariFieldDesc *, size_t, bool);
bool kg_method(KagariHostMethodDesc *, size_t);

#define RT ((KagariRuntime *)r)
#define CTX ((KagariNativeCtx *)c)
#define TASK ((KagariTask *)t)
static inline kg_id kg_create(KagariSharedProgram *p, KagariRuntimeLimits *limits, bool fixed, void *data) {
    return (kg_id)kagari_program_create_runtime(p, limits, fixed, data, kg_drop);
}
static inline void kg_free(kg_id r) { kagari_runtime_free(RT); }
static inline KagariStatus kg_set_data(kg_id r, void *data, KagariError **e) {
    return kagari_runtime_set_actor_data(RT, data, kg_drop, e);
}
static inline KagariStatus kg_call(kg_id r, KagariFunc *f, KagariVal *a, size_t n, KagariCancel *cancel, KagariVal *v, KagariError **e) {
    return kagari_runtime_call(RT, f, a, n, cancel, v, e);
}
static inline KagariStatus kg_callback(kg_id r, KagariRoot cb, KagariVal *a, size_t n, KagariCancel *cancel, KagariVal *v, KagariError **e) {
    return kagari_runtime_call_callback(RT, cb, a, n, cancel, v, e);
}
static inline KagariStatus kg_scoped(kg_id r, KagariFunc *f, KagariHostTypeId *id, void *data, KagariVal *a, size_t n, KagariCancel *cancel, KagariVal *v, KagariError **e) {
    return kagari_runtime_call_scoped(RT, f, id, data, a, n, cancel, v, e);
}
static inline KagariStatus kg_entry(kg_id r, KagariCancel *cancel, KagariVal *v, bool *failed, KagariError **e) {
    return kagari_runtime_run_entry(RT, cancel, v, failed, e);
}
static inline KagariStatus kg_register(kg_id r, KagariHostTypeId *id, void *data, KagariRegisteredHost **reg, KagariError **e) {
    return kagari_runtime_register_host(RT, id, data, kg_drop, reg, e);
}
static inline KagariStatus kg_remove(kg_id r, KagariRegisteredHost *reg, KagariError **e) {
    return kagari_runtime_remove_host(RT, reg, e);
}
static inline KagariStatus kg_proxy(kg_id r, KagariRegisteredHost *reg, KagariRoot *v, KagariError **e) {
    return kagari_runtime_root_host(RT, reg, v, e);
}
static inline KagariStatus kg_clone(kg_id r, KagariRoot x, KagariRoot *v, KagariError **e) {
    return kagari_root_clone(RT, x, v, e);
}
static inline KagariStatus kg_drop_root(kg_id r, KagariRoot x) { return kagari_root_drop(RT, x); }
static inline KagariStatus kg_string(kg_id r, KagariSlice s, KagariRoot *v, KagariError **e) {
    return kagari_string_new(RT, s, v, e);
}
static inline KagariStatus kg_copy(kg_id r, KagariRoot x, KagariBytes **v, KagariError **e) {
    return kagari_string_copy(RT, x, v, e);
}
static inline KagariStatus kg_get(kg_id r, KagariRoot x, KagariSlice field, KagariVal *v, KagariError **e) {
    return kagari_struct_get_field(RT, x, field, v, e);
}
static inline KagariStatus kg_array(kg_id r, KagariRoot x, uint32_t kind, bool writable, void *data, KagariError **e) {
    return kagari_array_with_slice(RT, x, kind, writable, kg_visit, data, e);
}
static inline void *kg_data(kg_id c) { return kagari_ctx_actor_data(CTX); }
static inline bool kg_cancelled(kg_id c) { return kagari_ctx_is_cancelled(CTX); }
static inline KagariStatus kg_error(kg_id c, KagariSlice s) { return kagari_ctx_set_error(CTX, s); }
static inline KagariStatus kg_retain(kg_id c, KagariRoot x, KagariRoot *v, KagariError **e) {
    return kagari_ctx_root_retain(CTX, x, v, e);
}
static inline KagariStatus kg_ctx_string(kg_id c, KagariSlice s, KagariRoot *v, KagariError **e) {
    return kagari_ctx_string_new(CTX, s, v, e);
}
static inline KagariStatus kg_ctx_copy(kg_id c, KagariRoot x, KagariBytes **v, KagariError **e) {
    return kagari_ctx_string_copy(CTX, x, v, e);
}
static inline KagariStatus kg_reenter(kg_id c, KagariRoot cb, KagariVal *a, size_t n, KagariVal *v, KagariError **e) {
    return kagari_ctx_call_callback(CTX, cb, a, n, v, e);
}
static inline KagariStatus kg_arm(kg_id r, void *data, KagariError **e) {
    return kagari_runtime_set_waker(RT, kg_wake, data, kg_drop, e);
}
static inline KagariStatus kg_submit(kg_id r, KagariFunc *f, KagariVal *a, size_t n, KagariCancel *cancel, kg_id *out, KagariError **e) {
    KagariTask *task = NULL;
    KagariStatus status = kagari_runtime_submit(RT, f, a, n, cancel, &task, e);
    *out = (kg_id)task;
    return status;
}
static inline KagariStatus kg_drive(kg_id r, KagariDriveStatus *s, KagariError **e) {
    return kagari_runtime_drive_ready(RT, s, e);
}
static inline KagariStatus kg_poll(kg_id r, kg_id t, bool *ready, KagariError **e) {
    return kagari_task_poll(RT, TASK, ready, e);
}
static inline KagariStatus kg_take(kg_id r, kg_id t, KagariVal *v, KagariError **e) {
    return kagari_task_take_result(RT, TASK, v, e);
}
static inline KagariStatus kg_cancel(kg_id r, kg_id t, KagariError **e) { return kagari_task_cancel(RT, TASK, e); }
static inline void kg_discard(kg_id r, kg_id t) { kagari_task_free(RT, TASK); }
#undef RT
#undef CTX
#undef TASK
#endif
