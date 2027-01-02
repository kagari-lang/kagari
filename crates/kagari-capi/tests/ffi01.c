/* External C11 host. Run from the workspace root after capi_artifacts::produce. */
#ifdef _WIN32
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <pthread.h>
#include <time.h>
#endif
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "kagari.h"

#ifdef KAGARI_TEST_PANIC
extern uint32_t kagari_test_panic(KagariRuntime *, KagariError **);
#endif

_Static_assert(sizeof(KagariRoot) == 16, "root ABI");
_Static_assert(sizeof(KagariVal) == 24 && offsetof(KagariVal, as) == 8, "value ABI");
#define ARTIFACT "target/ffi01/"
#define FIX "crates/kagari-capi/tests/fixtures/"
#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #test); exit(EXIT_FAILURE); \
} } while (0)

static void status(uint32_t got, uint32_t want, KagariError *error, const char *call, int line) {
    if (got != want || (error != NULL) != (got != KAGARI_OK)) {
        fprintf(stderr, "%s:%d: %s: expected %u, got %u; diagnostic: ",
                __FILE__, line, call, (unsigned)want, (unsigned)got);
        if (error) {
            KagariSlice message = kagari_error_message(error);
            if (message.len) fwrite(message.ptr, 1, message.len, stderr);
        }
        fputc('\n', stderr);
        exit(EXIT_FAILURE);
    }
    if (error) {
        CHECK(kagari_error_kind(error) == got);
        KagariSlice message = kagari_error_message(error);
        KagariSlice code = kagari_error_code(error);
        KagariSlice trace = kagari_error_backtrace(error);
        CHECK(message.ptr && message.len);
        CHECK(!code.len || code.ptr);
        CHECK(!trace.len || trace.ptr);
        kagari_error_free(error);
    }
}

/* Sequence the call before inspecting its error output, even with NDEBUG. */
#define EXPECT(want, call) do { \
    KagariError *err = NULL; uint32_t result_status = (call); \
    status(result_status, (want), err, #call, __LINE__); \
} while (0)
#define OK(call) EXPECT(KAGARI_OK, call)
#define INVALID(call) EXPECT(KAGARI_ERR_INVALID_ARGUMENT, call)
#define STATE(call) EXPECT(KAGARI_ERR_INVALID_STATE, call)
#define CONFLICT(call) EXPECT(KAGARI_ERR_RELOAD_CONFLICT, call)

static const KagariSlice empty = {NULL, 0}, bad = {NULL, 1};
static const KagariRuntimeLimits limits = {8 * 1024 * 1024, 64 * 1024 * 1024};

static KagariSlice text(const char *s) {
    return (KagariSlice){(const uint8_t *)s, strlen(s)};
}

static KagariSlice read_file(const char *path) {
    FILE *file = fopen(path, "rb");
    if (!file) perror(path);
    CHECK(file && fseek(file, 0, SEEK_END) == 0);
    long size = ftell(file);
    CHECK(size > 0 && fseek(file, 0, SEEK_SET) == 0);
    uint8_t *buf = malloc((size_t)size);
    CHECK(buf && fread(buf, 1, (size_t)size, file) == (size_t)size);
    CHECK(fclose(file) == 0);
    return (KagariSlice){buf, (size_t)size};
}

static void release_file(KagariSlice file) {
    free((void *)file.ptr);
}

static bool equal(KagariSlice a, KagariSlice b) {
    return a.len == b.len && (!a.len || (a.ptr && b.ptr && !memcmp(a.ptr, b.ptr, a.len)));
}

static KagariEngine *build(uint32_t caps) {
    KagariEngineBuilder *b = kagari_engine_builder_new();
    CHECK(b);
    kagari_engine_builder_free(b);
    b = kagari_engine_builder_new();
    CHECK(b);
    INVALID(kagari_engine_build(b, NULL, &err));
    b = kagari_engine_builder_new();
    CHECK(b);
    INVALID(kagari_engine_builder_set_jit(b, UINT32_MAX, &err));
    INVALID(kagari_engine_builder_enable_std(b, UINT32_MAX, &err));
    INVALID(kagari_engine_builder_set_limits(b, NULL, &err));
    uint32_t jit = (caps & KAGARI_CAP_JIT) ? KAGARI_OK : KAGARI_ERR_UNSUPPORTED;
    EXPECT(jit, kagari_engine_builder_set_jit(b, KAGARI_JIT_TIERED, &err));
    EXPECT(jit, kagari_engine_builder_set_jit(b, KAGARI_JIT_EAGER, &err));
    EXPECT((caps & KAGARI_CAP_STDLIB) ? KAGARI_OK : KAGARI_ERR_UNSUPPORTED,
           kagari_engine_builder_enable_std(b, KAGARI_STD_ALL, &err));
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(b, &engine, &err));
    CHECK(engine);
    KagariEngine *copy = kagari_engine_clone(engine);
    kagari_engine_free(engine);
    CHECK(copy);
    return copy;
}

static KagariSharedProgram *load(KagariEngine *engine, const char *path) {
    KagariSlice bytes = read_file(path);
    KagariSharedProgram *p = NULL;
    OK(kagari_engine_load_bytes(engine, bytes, NULL, &p, &err));
    release_file(bytes);
    CHECK(p);
    return p;
}

static KagariRuntime *actor(KagariSharedProgram *p, bool fixed) {
    KagariRuntime *rt = kagari_program_create_runtime(p, fixed ? &limits : NULL, fixed, NULL, NULL);
    CHECK(rt);
    return rt;
}

static KagariFunc *bind_checked(KagariSharedProgram *p, const char *name,
                                const uint32_t *params, size_t count, uint32_t ret) {
    KagariSignatureDesc sig = {params, count, ret};
    KagariFunc *fn = NULL;
    OK(kagari_program_bind_func(p, text(name), KAGARI_CALL_SYNC, &sig, &fn, &err));
    CHECK(fn && kagari_func_param_count(fn) == count && kagari_func_return_type(fn) == ret);
    for (size_t i = 0; i < count; ++i) CHECK(kagari_func_param_type(fn, i) == params[i]);
    return fn;
}

static KagariVal invoke(KagariRuntime *rt, KagariFunc *fn, const KagariVal *args, size_t count) {
    KagariVal ret;
    memset(&ret, 0xa5, sizeof ret);
    OK(kagari_runtime_call(rt, fn, args, count, NULL, &ret, &err));
    CHECK(ret.reserved == 0);
    return ret;
}

static void check_i32(KagariVal val, int32_t expected) {
    CHECK(val.tag == KAGARI_VAL_I32 && val.reserved == 0 && val.as.i64 == expected);
}

static void rejected(KagariRuntime *rt, KagariFunc *fn, const KagariVal *args,
                     size_t count, const KagariCancel *cancel, uint32_t reason) {
    KagariVal ret;
    memset(&ret, 0xa5, sizeof ret);
    EXPECT(reason, kagari_runtime_call(rt, fn, args, count, cancel, &ret, &err));
    CHECK(ret.tag == 0 && ret.reserved == 0 && ret.as.u64 == 0);
}

static KagariVal entry(KagariRuntime *rt, bool script_error) {
    KagariVal ret;
    bool failed = !script_error;
    OK(kagari_runtime_run_entry(rt, NULL, &ret, &failed, &err));
    CHECK(failed == script_error && ret.reserved == 0);
    return ret;
}

static void packages(KagariEngine *engine) {
    KagariSharedProgram *app = load(engine, ARTIFACT "graph.kapp");
    KagariSlice base = read_file(ARTIFACT "graph-0.kbc");
    KagariSlice deps[] = {read_file(ARTIFACT "graph-3.kbc"), read_file(ARTIFACT "graph-2.kbc"),
                          read_file(ARTIFACT "graph-1.kbc")};
    KagariSharedProgram *p = app;
    INVALID(kagari_engine_load_bytes(engine, bad, NULL, &p, &err));
    CHECK(!p);
    INVALID(kagari_engine_load_bytes(engine, base, NULL, NULL, &err));
    EXPECT(KAGARI_ERR_VERIFY, kagari_engine_load_bytes(engine, empty, NULL, &p, &err));
    CHECK(!p);
    INVALID(kagari_engine_load_package(engine, base, NULL, 1, NULL, &p, &err));
    INVALID(kagari_engine_load_package(engine, base, &bad, 1, NULL, &p, &err));
    EXPECT(KAGARI_ERR_VERIFY, kagari_engine_load_package(engine, base, NULL, 0, NULL, &p, &err));
    CHECK(!p);
    OK(kagari_engine_load_package(engine, base, deps, COUNT(deps), NULL, &p, &err));
    release_file(base);
    for (size_t i = 0; i < COUNT(deps); ++i) release_file(deps[i]);
    CHECK(p);
    KagariRuntime *a = actor(app, false), *b = actor(p, true);
    KagariFunc *score = bind_checked(p, "score", NULL, 0, KAGARI_VAL_I32);
    kagari_program_free(app);
    kagari_program_free(p);
    check_i32(entry(a, false), 42);
    check_i32(entry(b, false), 42);
    rejected(a, score, NULL, 0, NULL, KAGARI_ERR_INVALID_STATE);
    check_i32(invoke(b, score, NULL, 0), 42);
    kagari_func_free(score);
    kagari_runtime_free(a);
    kagari_runtime_free(b);
}

static void check_string(KagariRuntime *rt, KagariRoot root, KagariSlice expected) {
    KagariBytes *bytes = NULL;
    OK(kagari_string_copy(rt, root, &bytes, &err));
    CHECK(bytes && equal(kagari_bytes_slice(bytes), expected));
    kagari_bytes_free(bytes);
}

static void entries(KagariEngine *engine) {
    KagariSharedProgram *p = load(engine, ARTIFACT "entry.kbc");
    KagariRuntime *rt = actor(p, false);
    kagari_program_free(p);
    bool untouched = true;
    INVALID(kagari_runtime_run_entry(rt, NULL, NULL, &untouched, &err));
    CHECK(!untouched);
    KagariVal cleared = {.tag = KAGARI_VAL_I64, .as.i64 = -1};
    INVALID(kagari_runtime_run_entry(rt, NULL, &cleared, NULL, &err));
    CHECK(!cleared.tag && !cleared.as.i64);
    check_i32(entry(rt, false), 42);
    KagariVal failure = entry(rt, true);
    CHECK(failure.tag == KAGARI_VAL_ROOT);
    bool script_error = true;
    KagariVal ret = failure;
    EXPECT(KAGARI_ERR_RUNTIME_FAULT, kagari_runtime_run_entry(rt, NULL, &ret, &script_error, &err));
    CHECK(!script_error && !ret.tag && !ret.reserved && !ret.as.u64);
    check_string(rt, failure.as.root, text("rejected"));
    CHECK(kagari_root_drop(rt, failure.as.root) == KAGARI_OK);
    check_i32(entry(rt, false), 1);
    kagari_runtime_free(rt);
}

static void binding(KagariSharedProgram *p, KagariRuntime *rt) {
    KagariSlice name = text("echo_i32");
    KagariFunc *fn = NULL;
    OK(kagari_program_try_bind_func(p, name, KAGARI_CALL_SYNC, NULL, &fn, &err));
    CHECK(fn && kagari_func_param_count(fn) == 1 && kagari_func_param_type(fn, 0) == KAGARI_VAL_I32);
    KagariFunc *out = fn;
    OK(kagari_program_try_bind_func(p, text("absent"), KAGARI_CALL_SYNC, NULL, &out, &err));
    CHECK(!out);
    out = fn;
    EXPECT(KAGARI_ERR_BIND, kagari_program_bind_func(p, text("absent"), KAGARI_CALL_SYNC, NULL, &out, &err));
    CHECK(!out);
    EXPECT(KAGARI_ERR_BIND, kagari_program_try_bind_func(p, name, KAGARI_CALL_ASYNC, NULL, &out, &err));
    EXPECT(KAGARI_ERR_BIND, kagari_program_bind_func(p, name, KAGARI_CALL_SCOPED, NULL, &out, &err));
    CHECK(!out);
    INVALID(kagari_program_bind_func(p, name, UINT32_MAX, NULL, &out, &err));
    uint32_t param = KAGARI_VAL_BOOL;
    KagariSignatureDesc sig = {&param, 1, KAGARI_VAL_I32};
    EXPECT(KAGARI_ERR_BIND, kagari_program_try_bind_func(p, name, KAGARI_CALL_SYNC, &sig, &out, &err));
    param = KAGARI_VAL_I32;
    sig.return_type = KAGARI_VAL_U32;
    EXPECT(KAGARI_ERR_BIND, kagari_program_bind_func(p, name, KAGARI_CALL_SYNC, &sig, &out, &err));
    sig.return_type = UINT32_MAX;
    INVALID(kagari_program_bind_func(p, name, KAGARI_CALL_SYNC, &sig, &out, &err));
    INVALID(kagari_program_try_bind_func(p, text("absent"), KAGARI_CALL_SYNC, &sig, &out, &err));
    sig.return_type = KAGARI_VAL_I32;
    sig.params = NULL;
    INVALID(kagari_program_bind_func(p, name, KAGARI_CALL_SYNC, &sig, &out, &err));
    CHECK(!out);
    KagariVal arg = {.tag = KAGARI_VAL_I32, .as.i64 = 9};
    rejected(rt, fn, NULL, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
    rejected(rt, fn, &arg, SIZE_MAX, NULL, KAGARI_ERR_INVALID_ARGUMENT);
    INVALID(kagari_runtime_call(rt, fn, &arg, 1, NULL, NULL, &err));
    CHECK(kagari_runtime_call(rt, fn, NULL, 1, NULL, &arg, NULL) == KAGARI_ERR_INVALID_ARGUMENT);
    arg.tag = KAGARI_VAL_HOST_OBJ;
    rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_STATE);
    arg.tag = KAGARI_VAL_CALLBACK;
    rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_STATE);
    arg.tag = UINT32_MAX;
    rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
    arg.tag = KAGARI_VAL_I32;
    arg.reserved = 1;
    rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
    kagari_func_free(fn);
}

static void scalars(KagariSharedProgram *p, KagariRuntime *rt) {
    static const struct { const char *name; KagariVal value; } cases[] = {
        {"echo_unit", {.tag = KAGARI_VAL_UNIT}},
        {"echo_bool", {.tag = KAGARI_VAL_BOOL, .as.u64 = 0}},
        {"echo_bool", {.tag = KAGARI_VAL_BOOL, .as.u64 = 1}},
        {"echo_i8", {.tag = KAGARI_VAL_I8, .as.i64 = INT8_MIN}},
        {"echo_i16", {.tag = KAGARI_VAL_I16, .as.i64 = INT16_MIN}},
        {"echo_i32", {.tag = KAGARI_VAL_I32, .as.i64 = INT32_MIN}},
        {"echo_i64", {.tag = KAGARI_VAL_I64, .as.i64 = INT64_MIN}},
        {"echo_u8", {.tag = KAGARI_VAL_U8, .as.u64 = UINT8_MAX}},
        {"echo_u16", {.tag = KAGARI_VAL_U16, .as.u64 = UINT16_MAX}},
        {"echo_u32", {.tag = KAGARI_VAL_U32, .as.u64 = UINT32_MAX}},
        {"echo_u64", {.tag = KAGARI_VAL_U64, .as.u64 = UINT64_MAX}},
        {"echo_f32", {.tag = KAGARI_VAL_F32, .as.f32 = -13.25f}},
        {"echo_f32", {.tag = KAGARI_VAL_F32, .as.f32 = -0.0f}},
        {"echo_f64", {.tag = KAGARI_VAL_F64, .as.f64 = 1.0000000000000002}},
        {"echo_f64", {.tag = KAGARI_VAL_F64, .as.f64 = -0.0}},
        {"echo_char", {.tag = KAGARI_VAL_CHAR, .as.u64 = 0x10ffff}},
    };
    for (size_t i = 0; i < COUNT(cases); ++i) {
        KagariVal arg = cases[i].value;
        KagariFunc *fn = bind_checked(p, cases[i].name, &arg.tag, 1, arg.tag);
        KagariVal ret = invoke(rt, fn, &arg, 1);
        CHECK(ret.tag == arg.tag);
        if (arg.tag != KAGARI_VAL_UNIT) {
            size_t width = arg.tag == KAGARI_VAL_F32 ? sizeof(float) : sizeof(uint64_t);
            CHECK(!memcmp(&ret.as, &arg.as, width));
        }
        if (arg.tag >= KAGARI_VAL_I8 && arg.tag <= KAGARI_VAL_I32) {
            arg.as.i64--;
            rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
            arg.as.i64 = -cases[i].value.as.i64;
            rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
        } else if (arg.tag >= KAGARI_VAL_U8 && arg.tag <= KAGARI_VAL_U32) {
            arg.as.u64++;
            rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
        } else if (arg.tag == KAGARI_VAL_BOOL || arg.tag == KAGARI_VAL_CHAR) {
            arg.as.u64 = arg.tag == KAGARI_VAL_BOOL ? 2 : 0xd800;
            rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
            arg.as.u64 = arg.tag == KAGARI_VAL_BOOL ? UINT64_MAX : 0x110000;
            rejected(rt, fn, &arg, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
        }
        kagari_func_free(fn);
    }
}

static void roots(KagariSharedProgram *p) {
    KagariRuntime *a = actor(p, false), *b = actor(p, false);
    KagariFunc *make = bind_checked(p, "player", NULL, 0, KAGARI_TYPE_STRUCT);
    uint32_t players[] = {KAGARI_TYPE_STRUCT, KAGARI_TYPE_STRUCT};
    KagariFunc *f = bind_checked(p, "f", players, 2, KAGARI_VAL_I32);
    KagariVal player = invoke(a, make, NULL, 0), other = invoke(b, make, NULL, 0);
    CHECK(player.tag == KAGARI_VAL_ROOT && other.tag == KAGARI_VAL_ROOT);
    KagariRoot first = player.as.root, second = other.as.root;
    CHECK(first.actor_id != second.actor_id && first.slot == second.slot && first.generation == second.generation);
    KagariVal pair[] = {player, player};
    rejected(b, f, pair, 2, NULL, KAGARI_ERR_INVALID_STATE);
    CHECK(kagari_root_drop(b, first) == KAGARI_ERR_INVALID_STATE);
    KagariRoot copy = second;
    STATE(kagari_root_clone(b, first, &copy, &err));
    CHECK(!copy.actor_id && !copy.slot && !copy.generation);
    KagariFunc *team = bind_checked(p, "team", NULL, 0, KAGARI_TYPE_STRUCT);
    KagariVal wrong[] = {player, invoke(a, team, NULL, 0)};
    CHECK(wrong[1].tag == KAGARI_VAL_ROOT);
    rejected(a, f, wrong, 2, NULL, KAGARI_ERR_INVALID_ARGUMENT);
    CHECK(kagari_root_drop(a, wrong[1].as.root) == KAGARI_OK);
    kagari_func_free(team);
    KagariBytes *bytes = NULL;
    INVALID(kagari_string_copy(a, first, &bytes, &err));
    CHECK(!bytes);
    check_i32(invoke(a, f, pair, 2), 41);
    OK(kagari_root_clone(a, first, &copy, &err));
    CHECK(copy.actor_id == first.actor_id && copy.slot != first.slot);
    pair[1].as.root = copy;
    check_i32(invoke(a, f, pair, 2), 42);
    CHECK(kagari_root_drop(a, first) == KAGARI_OK);
    CHECK(kagari_root_drop(a, first) == KAGARI_ERR_INVALID_STATE);
    rejected(a, f, pair, 2, NULL, KAGARI_ERR_INVALID_STATE);
    KagariVal newer = invoke(a, make, NULL, 0);
    CHECK(newer.tag == KAGARI_VAL_ROOT && newer.as.root.slot == first.slot);
    CHECK(newer.as.root.generation > first.generation);
    rejected(a, f, pair, 2, NULL, KAGARI_ERR_INVALID_STATE);
    KagariRoot stale, forged = newer.as.root;
    forged.slot = UINT32_MAX;
    STATE(kagari_root_clone(a, forged, &stale, &err));
    STATE(kagari_root_clone(a, first, &stale, &err));
    CHECK(kagari_root_drop(a, first) == KAGARI_ERR_INVALID_STATE);
    pair[0].as.root = copy;
    check_i32(invoke(a, f, pair, 2), 43);
    CHECK(kagari_root_drop(a, copy) == KAGARI_OK);
    CHECK(kagari_root_drop(a, newer.as.root) == KAGARI_OK);
    pair[0] = pair[1] = other;
    check_i32(invoke(b, f, pair, 2), 41);
    kagari_runtime_free(b);
    CHECK(kagari_root_drop(b, second) == KAGARI_ERR_INVALID_STATE);
    STATE(kagari_root_clone(b, second, &stale, &err));
    rejected(b, make, NULL, 0, NULL, KAGARI_ERR_INVALID_STATE);
    kagari_runtime_free(a);
    kagari_func_free(f);
    kagari_func_free(make);
}

static KagariVal field(KagariRuntime *rt, KagariRoot root, const char *name, uint32_t expected) {
    KagariVal out;
    memset(&out, 0xa5, sizeof out);
    EXPECT(expected, kagari_struct_get_field(rt, root, text(name), &out, &err));
    if (expected != KAGARI_OK) {
        CHECK(!out.tag && !out.reserved && !out.as.root.actor_id && !out.as.root.slot && !out.as.root.generation);
    }
    return out;
}

static void fields(KagariSharedProgram *p) {
    KagariRuntime *a = actor(p, false), *b = actor(p, true);
    KagariFunc *make = bind_checked(p, "profile", NULL, 0, KAGARI_TYPE_STRUCT);
    KagariVal profile = invoke(a, make, NULL, 0);
    CHECK(profile.tag == KAGARI_VAL_ROOT);
    KagariRoot root = profile.as.root;
    check_i32(field(a, root, "rank", KAGARI_OK), 7);
    CHECK(field(a, root, "empty", KAGARI_OK).tag == KAGARI_VAL_UNIT);
    KagariVal name = field(a, root, "name", KAGARI_OK);
    KagariVal owner = field(a, root, "owner", KAGARI_OK);
    CHECK(name.tag == KAGARI_VAL_ROOT && owner.tag == KAGARI_VAL_ROOT);
    field(a, name.as.root, "rank", KAGARI_ERR_INVALID_ARGUMENT);
    field(a, root, "private_id", KAGARI_ERR_BIND);
    field(a, root, "missing", KAGARI_ERR_BIND);
    field(a, root, "history", KAGARI_ERR_UNSUPPORTED);
    field(a, root, "\xff", KAGARI_ERR_INVALID_ARGUMENT);
    field(b, root, "rank", KAGARI_ERR_INVALID_STATE);
    INVALID(kagari_struct_get_field(a, root, text("name"), NULL, &err));
    CHECK(kagari_root_drop(a, root) == KAGARI_OK);
    field(a, root, "rank", KAGARI_ERR_INVALID_STATE);
    check_string(a, name.as.root, text("Kagari"));
    check_i32(field(a, owner.as.root, "score", KAGARI_OK), 40);
    CHECK(kagari_root_drop(a, owner.as.root) == KAGARI_OK);
    CHECK(kagari_root_drop(a, name.as.root) == KAGARI_OK);
    kagari_func_free(make);
    kagari_runtime_free(a);
    kagari_runtime_free(b);
}

static void tight_strings(KagariSharedProgram *p) {
    KagariRuntimeLimits small = limits;
    small.max_heap_bytes = 12 * 1024;
    KagariRuntime *rt = kagari_program_create_runtime(p, &small, false, NULL, NULL);
    CHECK(rt);
    uint8_t input[8192];
    memset(input, 'x', sizeof input);
    KagariSlice data = {input, sizeof input};
    KagariVal arg = {.tag = KAGARI_VAL_ROOT};
    OK(kagari_string_new(rt, data, &arg.as.root, &err));
    KagariRoot duplicate;
    EXPECT(KAGARI_ERR_RUNTIME_FAULT, kagari_string_new(rt, data, &duplicate, &err));
    CHECK(!duplicate.actor_id);
    uint32_t string_type = KAGARI_TYPE_STRING;
    KagariFunc *save = bind_checked(p, "save", &string_type, 1, string_type);
    KagariVal result = invoke(rt, save, &arg, 1);
    CHECK(result.tag == KAGARI_VAL_ROOT);
    KagariVal saved = entry(rt, false);
    CHECK(saved.tag == KAGARI_VAL_ROOT);
    CHECK(kagari_root_drop(rt, arg.as.root) == KAGARI_OK);
    check_string(rt, result.as.root, data);
    CHECK(kagari_root_drop(rt, result.as.root) == KAGARI_OK);
    check_string(rt, saved.as.root, data);
    CHECK(kagari_root_drop(rt, saved.as.root) == KAGARI_OK);
    kagari_func_free(save);
    kagari_runtime_free(rt);
}

static void strings(KagariSharedProgram *p, KagariRuntime *rt) {
    uint32_t string_type = KAGARI_TYPE_STRING;
    KagariFunc *echo = bind_checked(p, "echo_string", &string_type, 1, string_type);
    KagariRoot s = {1, 1, 1};
    INVALID(kagari_string_new(rt, bad, &s, &err));
    CHECK(!s.actor_id && !s.slot && !s.generation);
    KagariSlice oversized = {(const uint8_t *)"x", SIZE_MAX};
    INVALID(kagari_string_new(rt, oversized, &s, &err));
    INVALID(kagari_string_new(rt, text("\xff"), &s, &err));
    OK(kagari_string_new(rt, empty, &s, &err));
    check_string(rt, s, empty);
    CHECK(kagari_root_drop(rt, s) == KAGARI_OK);
    const uint8_t data[] = {'a', 0, 0xe7, 0x8c, 0xab};
    KagariSlice input = {data, sizeof data};
    OK(kagari_string_new(rt, input, &s, &err));
    KagariVal arg = {.tag = KAGARI_VAL_ROOT, .as.root = s};
    KagariVal ret = invoke(rt, echo, &arg, 1);
    CHECK(ret.tag == KAGARI_VAL_ROOT && ret.as.root.slot != s.slot);
    check_string(rt, s, input);
    KagariRoot clone;
    OK(kagari_root_clone(rt, s, &clone, &err));
    CHECK(kagari_root_drop(rt, s) == KAGARI_OK);
    rejected(rt, echo, &arg, 1, NULL, KAGARI_ERR_INVALID_STATE);
    KagariBytes *bytes = NULL;
    STATE(kagari_string_copy(rt, s, &bytes, &err));
    CHECK(!bytes);
    check_string(rt, clone, input);
    CHECK(kagari_root_drop(rt, clone) == KAGARI_OK);
    OK(kagari_string_copy(rt, ret.as.root, &bytes, &err));
    CHECK(kagari_root_drop(rt, ret.as.root) == KAGARI_OK);
    CHECK(bytes && equal(kagari_bytes_slice(bytes), input));
    kagari_bytes_free(bytes);
    kagari_func_free(echo);
}

#ifdef _WIN32
static DWORD WINAPI trigger(void *data) {
    Sleep(50);
#else
static void *trigger(void *data) {
    struct timespec delay = {0, 50000000};
    while (nanosleep(&delay, &delay) != 0) CHECK(errno == EINTR);
#endif
    kagari_cancel_trigger(data);
    kagari_cancel_free(data);
    return 0;
}

static void cancellation(KagariSharedProgram *p, KagariRuntime *rt, uint32_t caps) {
    uint32_t i32 = KAGARI_VAL_I32;
    KagariFunc *spin = bind_checked(p, "spin", &i32, 1, i32);
    KagariFunc *started = bind_checked(p, "started", NULL, 0, KAGARI_VAL_BOOL);
    KagariCancel *cancel = kagari_cancel_new();
    CHECK(cancel && !kagari_cancel_is_cancelled(cancel));
    KagariCancel *worker = kagari_cancel_clone(cancel);
    CHECK(worker);
    KagariVal flag = invoke(rt, started, NULL, 0);
    CHECK(flag.tag == KAGARI_VAL_BOOL && !flag.as.u64);
#ifdef _WIN32
    HANDLE thread = CreateThread(NULL, 0, trigger, worker, 0, NULL);
    CHECK(thread);
#else
    pthread_t thread;
    CHECK(!pthread_create(&thread, NULL, trigger, worker));
#endif
    KagariVal arg = {.tag = KAGARI_VAL_I32, .as.i64 = 100000000};
    if (caps & KAGARI_CAP_CANCELLATION) {
        rejected(rt, spin, &arg, 1, cancel, KAGARI_ERR_CANCELLED);
    }
#ifdef _WIN32
    CHECK(WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(thread));
#else
    CHECK(!pthread_join(thread, NULL));
#endif
    CHECK(kagari_cancel_is_cancelled(cancel));
    arg.as.i64 = 3;
    rejected(rt, spin, &arg, 1, cancel, KAGARI_ERR_CANCELLED);
    kagari_cancel_free(cancel);
    flag = invoke(rt, started, NULL, 0);
    CHECK(flag.tag == KAGARI_VAL_BOOL && flag.as.u64 == ((caps & KAGARI_CAP_CANCELLATION) != 0));
    check_i32(invoke(rt, spin, &arg, 1), 3);
    kagari_func_free(started);
    kagari_func_free(spin);
}

typedef struct {
    KagariRuntime *saved;
    KagariFunc *fn;
    int drops;
} ActorData;

static void drop_actor(void *data) {
    ActorData *actor_data = data;
    CHECK(++actor_data->drops == 1);
    if (actor_data->saved) {
        rejected(actor_data->saved, actor_data->fn, NULL, 0, NULL, KAGARI_ERR_INVALID_STATE);
    }
}

static void actor_data(KagariSharedProgram *p) {
    KagariFunc *fn = bind_checked(p, "started", NULL, 0, KAGARI_VAL_BOOL);
    ActorData first = {NULL, fn, 0}, last = {0};
    KagariRuntime *rt = kagari_program_create_runtime(p, &limits, true, &first, drop_actor);
    CHECK(rt);
    first.saved = rt;
    OK(kagari_runtime_set_actor_data(rt, &last, drop_actor, &err));
    CHECK(first.drops == 1 && last.drops == 0);
    CHECK(invoke(rt, fn, NULL, 0).tag == KAGARI_VAL_BOOL);
#ifdef KAGARI_TEST_PANIC
    EXPECT(KAGARI_ERR_PANIC, kagari_test_panic(rt, &err));
    rejected(rt, fn, NULL, 0, NULL, KAGARI_ERR_PANIC);
    rejected(rt, fn, NULL, 0, NULL, KAGARI_ERR_PANIC);
#endif
    kagari_runtime_free(rt);
    CHECK(first.drops == 1 && last.drops == 1);
    kagari_func_free(fn);
}

typedef struct {
    KagariRuntime *saved;
    KagariNativeCtx *ctx;
    KagariRoot borrowed, created;
    KagariCancel *cancel;
    enum { DECORATE, FAIL_HOST, CANCEL_CALL, EXHAUST_HEAP } action;
} ProviderActor;

typedef struct {
    KagariFunc *greet;
    ProviderActor *active;
    int drops;
} Provider;

static void drop_provider(void *data) {
    Provider *provider = data;
    CHECK(++provider->drops == 1);
}

static KagariStatus decorate(void *data, KagariNativeCtx *ctx, const KagariVal *args,
                             size_t argc, KagariVal *out_ret, KagariError **out_err) {
    (void)out_err;
    Provider *provider = data;
    CHECK(provider && !provider->drops && ctx && out_ret);
    ProviderActor *a = kagari_ctx_actor_data(ctx);
    CHECK(a && a == provider->active && !a->ctx);
    a->ctx = ctx;
    CHECK(argc == 1 && args && args[0].tag == KAGARI_VAL_ROOT && !args[0].reserved);
    a->borrowed = args[0].as.root;
    rejected(a->saved, provider->greet, NULL, 0, NULL, KAGARI_ERR_INVALID_STATE);
    CHECK(!kagari_ctx_is_cancelled(ctx));

    KagariBytes *copy = NULL;
    OK(kagari_ctx_string_copy(ctx, a->borrowed, &copy, &err));
    CHECK(copy);
    KagariSlice input = kagari_bytes_slice(copy);
    CHECK(equal(input, text("hello")));
    uint8_t result[sizeof "hello"];
    memcpy(result, input.ptr, input.len);
    result[input.len] = '!';
    kagari_bytes_free(copy);
    KagariSlice reply = {result, sizeof result};
    OK(kagari_ctx_string_new(ctx, reply, &a->created, &err));
    *out_ret = (KagariVal){.tag = KAGARI_VAL_ROOT, .as.root = a->created};

    /* Even a valid return and KAGARI_OK must not hide a terminal failure. */
    if (a->action == FAIL_HOST) {
        CHECK(kagari_ctx_set_error(ctx, text("decoration failed")) == KAGARI_OK);
        return KAGARI_ERR_HOST_CALLBACK;
    }
    if (a->action == CANCEL_CALL) {
        kagari_cancel_trigger(a->cancel);
        CHECK(kagari_ctx_is_cancelled(ctx));
    } else if (a->action == EXHAUST_HEAP) {
        uint8_t large[16 * 1024];
        memset(large, 'x', sizeof large);
        KagariSlice oversized = {large, sizeof large};
        KagariRoot root;
        EXPECT(KAGARI_ERR_RUNTIME_FAULT, kagari_ctx_string_new(ctx, oversized, &root, &err));
        CHECK(!root.actor_id);
    }
    return KAGARI_OK;
}

static void expired_callback(ProviderActor *a) {
    CHECK(a->ctx);
    KagariRoot root;
    KagariBytes *copy = NULL;
    STATE(kagari_ctx_string_new(a->ctx, text("late"), &root, &err));
    STATE(kagari_ctx_string_copy(a->ctx, a->borrowed, &copy, &err));
    CHECK(!root.actor_id && !copy);
    CHECK(kagari_ctx_set_error(a->ctx, text("late")) == KAGARI_ERR_INVALID_STATE);
    STATE(kagari_string_copy(a->saved, a->borrowed, &copy, &err));
    STATE(kagari_string_copy(a->saved, a->created, &copy, &err));
    a->ctx = NULL;
}

static void providers(bool source) {
    CHECK(kagari_ctx_set_error(NULL, text("invalid")) == KAGARI_ERR_INVALID_STATE);
    Provider provider = {0};
    KagariEngineBuilder *b = kagari_engine_builder_new();
    KagariModuleBuilder *module = kagari_module_builder_new(text("game"));
    CHECK(b && module);
    uint32_t string_type = KAGARI_TYPE_STRING;
    KagariFnDesc desc = {text("decorate"), {&string_type, 1, string_type}, KAGARI_EFFECT_CONTEXT, NULL, 0};
    desc.effects = UINT32_MAX;
    INVALID(kagari_module_add_fn(module, &desc, decorate, &provider, drop_provider, &err));
    desc.effects = KAGARI_EFFECT_CONTEXT;
    OK(kagari_module_add_fn(module, &desc, decorate, &provider, drop_provider, &err));
    EXPECT(KAGARI_ERR_CONFIG, kagari_module_add_fn(module, &desc, decorate, &provider, drop_provider, &err));
    CHECK(!provider.drops);
    OK(kagari_engine_builder_add_module(b, module, &err));
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(b, &engine, &err));
    CHECK(engine);
    KagariSharedProgram *p = NULL;
    if (source) {
        KagariSlice src = read_file(FIX "provider.kgr");
        OK(kagari_engine_compile_source(engine, src, NULL, &p, &err));
        release_file(src);
    } else {
        p = load(engine, ARTIFACT "provider.kbc");
    }
    kagari_engine_free(engine);
    CHECK(p && !provider.drops);
    provider.greet = bind_checked(p, "greet", NULL, 0, string_type);
    ProviderActor tight = {.action = EXHAUST_HEAP}, normal = {0};
    KagariRuntimeLimits small = limits;
    small.max_heap_bytes = 12 * 1024;
    tight.saved = kagari_program_create_runtime(p, &small, false, &tight, NULL);
    normal.saved = kagari_program_create_runtime(p, NULL, true, &normal, NULL);
    CHECK(tight.saved && normal.saved);
    kagari_program_free(p);
    CHECK(!provider.drops);

    provider.active = &tight;
    rejected(tight.saved, provider.greet, NULL, 0, NULL, KAGARI_ERR_RUNTIME_FAULT);
    expired_callback(&tight);
    kagari_runtime_free(tight.saved);
    CHECK(!provider.drops);

    provider.active = &normal;
    normal.action = FAIL_HOST;
    rejected(normal.saved, provider.greet, NULL, 0, NULL, KAGARI_ERR_HOST_CALLBACK);
    expired_callback(&normal);
    normal.action = CANCEL_CALL;
    normal.cancel = kagari_cancel_new();
    CHECK(normal.cancel && !kagari_cancel_is_cancelled(normal.cancel));
    rejected(normal.saved, provider.greet, NULL, 0, normal.cancel, KAGARI_ERR_CANCELLED);
    CHECK(kagari_cancel_is_cancelled(normal.cancel));
    kagari_cancel_free(normal.cancel);
    expired_callback(&normal);

    normal.action = DECORATE;
    KagariVal ret = invoke(normal.saved, provider.greet, NULL, 0);
    CHECK(ret.tag == KAGARI_VAL_ROOT);
    expired_callback(&normal);
    check_string(normal.saved, ret.as.root, text("hello!"));
    CHECK(kagari_root_drop(normal.saved, ret.as.root) == KAGARI_OK);
    kagari_func_free(provider.greet);
    CHECK(!provider.drops);
    kagari_runtime_free(normal.saved);
    CHECK(provider.drops == 1);
}

static KagariPreparedUpdate *prepare(KagariSharedProgram *p, KagariSlice patch,
                                     const KagariModuleIdentity *owner) {
    KagariPreparedUpdate *draft = NULL;
    OK(kagari_program_prepare_patch(p, patch, owner, 1, NULL, &draft, &err));
    CHECK(draft);
    return draft;
}

static void updates(KagariEngine *engine, KagariSharedProgram *p, bool source) {
    KagariSharedProgram *other = load(engine, ARTIFACT "v2.kbc");
    KagariSharedProgram *alias = kagari_program_clone(p);
    CHECK(alias);
    KagariRuntime *live = actor(p, false), *fixed = actor(p, true), *foreign = actor(other, false);
    KagariFunc *version = bind_checked(p, "version", NULL, 0, KAGARI_VAL_I32);
    KagariFunc *saved = bind_checked(p, "saved", NULL, 0, KAGARI_VAL_I32);
    KagariFunc *independent = bind_checked(other, "version", NULL, 0, KAGARI_VAL_I32);
    check_i32(invoke(live, version, NULL, 0), source ? 1 : 2);
    check_i32(invoke(live, saved, NULL, 0), source ? 11 : 22);
    KagariSlice next = read_file(FIX "v2.kgr");
    if (source) {
        EXPECT(KAGARI_ERR_COMPILE, kagari_program_reload_source(alias, text("pub fn ("), NULL, &err));
        check_i32(invoke(live, version, NULL, 0), 1);
        OK(kagari_program_reload_source(alias, next, NULL, &err));
        check_i32(invoke(live, saved, NULL, 0), 12);
    }
    check_i32(invoke(live, version, NULL, 0), 2);
    KagariSlice digest = read_file(source ? ARTIFACT "reloaded.predecessor" : ARTIFACT "loaded.predecessor");
    KagariBytes *before = NULL;
    OK(kagari_program_patch_predecessor(p, &before, &err));
    CHECK(before && digest.len == 32 && equal(kagari_bytes_slice(before), digest));
    KagariSlice patch = read_file(source ? ARTIFACT "reloaded.patch" : ARTIFACT "loaded.patch");
    KagariSlice package = read_file(ARTIFACT "owner");
    KagariModuleIdentity owner = {package, NULL, 0};
    KagariModuleIdentity wrong = {text("wrong::package"), NULL, 0};
    KagariPreparedUpdate *abandoned = prepare(p, patch, &owner), *out = abandoned;
    CONFLICT(kagari_program_prepare_patch(p, patch, &wrong, 1, NULL, &out, &err));
    CHECK(!out);
    kagari_prepared_update_free(abandoned);
    KagariSlice segment = text("wrong");
    wrong = (KagariModuleIdentity){package, &segment, 1};
    CONFLICT(kagari_program_prepare_patch(p, patch, &wrong, 1, NULL, &out, &err));
    CONFLICT(kagari_program_prepare_patch(p, patch, NULL, 0, NULL, &out, &err));
    INVALID(kagari_program_prepare_patch(p, patch, NULL, 1, NULL, &out, &err));
    wrong.segments = NULL;
    INVALID(kagari_program_prepare_patch(p, patch, &wrong, 1, NULL, &out, &err));
    KagariSlice segments[65];
    for (size_t i = 0; i < COUNT(segments); ++i) segments[i] = text("a");
    wrong = (KagariModuleIdentity){package, segments, COUNT(segments)};
    INVALID(kagari_program_prepare_patch(p, patch, &wrong, 1, NULL, &out, &err));
    static uint8_t long_name[32768];
    memset(long_name, 'a', sizeof long_name);
    segments[0] = segments[1] = (KagariSlice){long_name, sizeof long_name};
    wrong.segment_count = 2;
    INVALID(kagari_program_prepare_patch(p, patch, &wrong, 1, NULL, &out, &err));
    KagariSlice full = read_file(ARTIFACT "v2.kbc");
    CONFLICT(kagari_program_prepare_patch(p, full, &owner, 1, NULL, &out, &err));
    CHECK(!out);
    release_file(full);
    KagariBytes *unchanged = NULL;
    OK(kagari_program_patch_predecessor(p, &unchanged, &err));
    CHECK(unchanged && equal(kagari_bytes_slice(unchanged), digest));
    kagari_bytes_free(unchanged);
    KagariPreparedUpdate *misdirected = prepare(p, patch, &owner);
    CONFLICT(kagari_program_publish(other, misdirected, NULL, &err));
    check_i32(invoke(foreign, independent, NULL, 0), 2);
    KagariCancel *cancel = kagari_cancel_new();
    CHECK(cancel);
    kagari_cancel_trigger(cancel);
    EXPECT(KAGARI_ERR_CANCELLED, kagari_program_prepare_patch(p, patch, &owner, 1, cancel, &out, &err));
    CHECK(!out);
    KagariPreparedUpdate *cancelled = prepare(p, patch, &owner);
    EXPECT(KAGARI_ERR_CANCELLED, kagari_program_publish(alias, cancelled, cancel, &err));
    kagari_cancel_free(cancel);
    check_i32(invoke(live, version, NULL, 0), 2);
    KagariPreparedUpdate *stale = prepare(p, patch, &owner), *winner = prepare(p, patch, &owner);
    release_file(package);
    release_file(patch);
    OK(kagari_program_publish(alias, winner, NULL, &err));
    CONFLICT(kagari_program_publish(p, stale, NULL, &err));
    KagariBytes *after = NULL;
    OK(kagari_program_patch_predecessor(p, &after, &err));
    CHECK(after && kagari_bytes_slice(after).len == 32 && !equal(kagari_bytes_slice(after), digest));
    CHECK(equal(kagari_bytes_slice(before), digest));
    kagari_bytes_free(before);
    kagari_bytes_free(after);
    release_file(digest);
    if (source) STATE(kagari_program_reload_source(p, next, NULL, &err));
    release_file(next);
    kagari_program_free(alias);
    check_i32(invoke(live, version, NULL, 0), 3);
    check_i32(invoke(live, saved, NULL, 0), source ? 13 : 23);
    check_i32(invoke(fixed, version, NULL, 0), source ? 1 : 2);
    check_i32(invoke(foreign, independent, NULL, 0), 2);
    kagari_func_free(version);
    kagari_func_free(saved);
    kagari_func_free(independent);
    kagari_runtime_free(live);
    kagari_runtime_free(fixed);
    kagari_runtime_free(foreign);
    kagari_program_free(other);
}

static void std_selection(uint32_t caps) {
    const uint32_t masks[] = {0, KAGARI_STD_MATH, KAGARI_STD_COLLECTIONS};
    for (size_t i = 0; i < COUNT(masks); ++i) {
        KagariEngineBuilder *b = kagari_engine_builder_new();
        CHECK(b);
        if (caps & KAGARI_CAP_STDLIB) {
            OK(kagari_engine_builder_enable_std(b, KAGARI_STD_ALL, &err));
        } else if (masks[i]) {
            EXPECT(KAGARI_ERR_UNSUPPORTED, kagari_engine_builder_enable_std(b, masks[i], &err));
            kagari_engine_builder_free(b);
            continue;
        }
        OK(kagari_engine_builder_enable_std(b, masks[i], &err));
        INVALID(kagari_engine_builder_enable_std(b, UINT32_MAX, &err));
        KagariEngine *engine = NULL;
        OK(kagari_engine_build(b, &engine, &err));
        if (caps & KAGARI_CAP_SOURCE) {
            KagariSharedProgram *p = NULL;
            KagariSlice gcd = read_file("crates/kagari/tests/fixtures/sdk/gcd.kgr");
            uint32_t wanted = masks[i] == KAGARI_STD_MATH ? KAGARI_OK : KAGARI_ERR_COMPILE;
            EXPECT(wanted, kagari_engine_compile_source(engine, gcd, NULL, &p, &err));
            CHECK((p != NULL) == (wanted == KAGARI_OK));
            kagari_program_free(p);
            release_file(gcd);
        }
        kagari_engine_free(engine);
    }
}

static void sources(KagariEngine *engine, KagariSharedProgram *loaded, uint32_t caps) {
    KagariSlice src = read_file(FIX "v1.kgr");
    KagariSlice path = text(FIX "v1.kgr"), dir = text(ARTIFACT ".kagari-host/declarations");
    KagariSharedProgram *p = loaded;
    if (caps & KAGARI_CAP_SOURCE) {
        OK(kagari_engine_export_declarations(engine, dir, &err));
        release_file(read_file(ARTIFACT ".kagari-host/std-profile.toml"));
        EXPECT(KAGARI_ERR_COMPILE, kagari_engine_compile_source(engine, text("pub fn ("), NULL, &p, &err));
        CHECK(!p);
        OK(kagari_engine_compile_file(engine, path, NULL, &p, &err));
        CHECK(p);
        KagariFunc *fn = bind_checked(p, "version", NULL, 0, KAGARI_VAL_I32);
        KagariRuntime *rt = actor(p, false);
        check_i32(invoke(rt, fn, NULL, 0), 1);
        kagari_runtime_free(rt);
        kagari_func_free(fn);
        kagari_program_free(p);
        OK(kagari_engine_compile_source(engine, src, NULL, &p, &err));
        CHECK(p);
        updates(engine, p, true);
        kagari_program_free(p);
    } else {
        EXPECT(KAGARI_ERR_UNSUPPORTED, kagari_engine_export_declarations(engine, dir, &err));
        EXPECT(KAGARI_ERR_UNSUPPORTED, kagari_engine_compile_source(engine, src, NULL, &p, &err));
        CHECK(!p);
        p = loaded;
        EXPECT(KAGARI_ERR_UNSUPPORTED, kagari_engine_compile_file(engine, path, NULL, &p, &err));
        CHECK(!p);
        EXPECT(KAGARI_ERR_UNSUPPORTED, kagari_program_reload_source(loaded, src, NULL, &err));
    }
    release_file(src);
}

#include "host.h"
#include "array.h"
#include "callbacks.h"
#include "async.h"

int main(void) {
    CHECK(kagari_abi_version() == KAGARI_CAPI_ABI_VERSION && KAGARI_CAPI_ABI_VERSION == 1);
    uint32_t caps = kagari_capabilities();
#ifdef KAGARI_EXPECT_CAPS
    CHECK(caps == KAGARI_EXPECT_CAPS);
#endif
    std_selection(caps);
    providers(false);
    if (caps & KAGARI_CAP_SOURCE) {
        providers(true);
        host_objects();
        array_loans();
        retained_callbacks();
        async_tasks();
    }
    KagariEngine *configured = build(caps);
    packages(configured);
    kagari_engine_free(configured);

    /* Keep the patch target's installed provider set identical to the producer's. */
    KagariEngineBuilder *b = kagari_engine_builder_new();
    CHECK(b);
    OK(kagari_engine_builder_set_jit(b, KAGARI_JIT_OFF, &err));
    OK(kagari_engine_builder_set_limits(b, &limits, &err));
    OK(kagari_engine_builder_require_patch_support(b, true, &err));
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(b, &engine, &err));
    CHECK(engine);
    entries(engine);
    KagariSharedProgram *base = load(engine, ARTIFACT "v2.kbc");
    sources(engine, base, caps);
    updates(engine, base, false);
    kagari_program_free(base);
    KagariSharedProgram *p = load(engine, ARTIFACT "values.kbc");
    kagari_engine_free(engine);
    KagariRuntime *rt = actor(p, false);
    binding(p, rt);
    scalars(p, rt);
    roots(p);
    fields(p);
    strings(p, rt);
    tight_strings(p);
    cancellation(p, rt, caps);
    kagari_runtime_free(rt);
    actor_data(p);
    kagari_program_free(p);
    printf("FFI01 passed (capabilities: 0x%x)\n", (unsigned)caps);
    return EXIT_SUCCESS;
}
