/* Included by ffi01.c. The same C payload type implements two nominal schemas. */
typedef struct {
    KagariRuntime *runtime;
    KagariCancel *cancel;
    int32_t hp;
    unsigned commits, drops;
    unsigned *releases;
} HostObject;

typedef struct {
    unsigned *releases;
    int32_t hp;
} HostChange;

static void host_drop(void *data) {
    HostObject *object = data;
    CHECK(++object->drops == 1);
    /* Excluded both while removing an entry and after directory retirement. */
    KagariRoot unused;
    STATE(kagari_string_new(object->runtime, text("nested"), &unused, &err));
}

static KagariStatus host_get(const void *data, KagariVal *out) {
    const HostObject *object = data;
    *out = (KagariVal){.tag = KAGARI_VAL_I32, .as.i64 = object->hp};
    return KAGARI_OK;
}

static KagariStatus host_prepare(const void *data, KagariVal next, void **prepared) {
    const HostObject *object = data;
    CHECK(next.tag == KAGARI_VAL_I32 && !*prepared);
    KagariRoot unused;
    STATE(kagari_string_new(object->runtime, text("nested"), &unused, &err));
    HostChange *change = malloc(sizeof *change);
    CHECK(change);
    change->hp = (int32_t)next.as.i64;
    /* Instrumentation belongs to the test, not to the prepared target. */
    change->releases = object->releases;
    *prepared = change;
    if (object->cancel) kagari_cancel_trigger(object->cancel);
    return change->hp < 0 ? KAGARI_ERR_HOST_CALLBACK : KAGARI_OK;
}

static void host_commit(void *data, void *prepared) {
    HostObject *object = data;
    const HostChange *change = prepared;
    ++object->commits;
    object->hp = change->hp;
}

static void host_discard(void *prepared) {
    HostChange *change = prepared;
    ++*change->releases;
    free(change);
}

static KagariStatus host_add(void *data, const KagariVal *args, size_t count, KagariVal *out) {
    HostObject *object = data;
    CHECK(count == 1);
    check_i32(args[0], 2);
    object->hp += 2;
    *out = (KagariVal){.tag = KAGARI_VAL_UNIT};
    return KAGARI_OK;
}

static KagariStatus host_read(void *data, const KagariVal *args, size_t count, KagariVal *out) {
    (void)args;
    CHECK(count == 0);
    return host_get(data, out);
}

static KagariStatus meter_read(void *data, const KagariVal *args, size_t count, KagariVal *out) {
    CHECK(host_read(data, args, count, out) == KAGARI_OK);
    out->as.i64 += 100;
    return KAGARI_OK;
}

typedef struct {
    unsigned entries;
    KagariRoot retained;
} HostCallbackProbe;

static KagariStatus keep_callback(void *data, KagariNativeCtx *ctx, const KagariVal *args,
                                  size_t argc, KagariVal *out, KagariError **error) {
    (void)data;
    HostCallbackProbe *probe = kagari_ctx_actor_data(ctx);
    CHECK(probe && argc == 1 && args[0].tag == KAGARI_VAL_CALLBACK);
    ++probe->entries;
    *out = (KagariVal){.tag = KAGARI_VAL_UNIT};
    return kagari_ctx_root_retain(ctx, args[0].as.root, &probe->retained, error);
}

static KagariEngine *host_engine(void) {
    KagariEngineBuilder *builder = kagari_engine_builder_new();
    KagariModuleBuilder *module = kagari_module_builder_new(text("game"));
    CHECK(builder && module);
    KagariFieldDesc hp = {text("hp"), KAGARI_VAL_I32, host_get, host_prepare, NULL, host_discard};
    KagariHostTypeDesc type = {text("Actor"), &hp, 1};
    INVALID(kagari_module_add_host_type(module, &type, &err));
    hp.commit = host_commit;
    OK(kagari_module_add_host_type(module, &type, &err));
    EXPECT(KAGARI_ERR_CONFIG, kagari_module_add_host_type(module, &type, &err));
    type = (KagariHostTypeDesc){text("Meter"), NULL, 0};
    OK(kagari_module_add_host_type(module, &type, &err));
    uint32_t param = KAGARI_VAL_I32;
    KagariHostMethodDesc method = {text("Actor"), text("add"), {&param, 1, KAGARI_VAL_UNIT},
                                   UINT32_MAX, host_add};
    INVALID(kagari_module_add_host_method(module, &method, &err));
    method.access = KAGARI_HOST_UNIQUE;
    OK(kagari_module_add_host_method(module, &method, &err));
    method = (KagariHostMethodDesc){text("Actor"), text("read"), {NULL, 0, KAGARI_VAL_I32},
                                    KAGARI_HOST_SHARED, host_read};
    OK(kagari_module_add_host_method(module, &method, &err));
    method.receiver = text("Meter");
    method.invoke = meter_read;
    OK(kagari_module_add_host_method(module, &method, &err));
    uint32_t callback = KAGARI_VAL_CALLBACK;
    KagariSignatureDesc reader = {NULL, 0, KAGARI_VAL_I32};
    KagariFnDesc keep = {text("keep"), {&callback, 1, KAGARI_VAL_UNIT}, KAGARI_EFFECT_CONTEXT, &reader, 1};
    OK(kagari_module_add_fn(module, &keep, keep_callback, NULL, NULL, &err));
    OK(kagari_engine_builder_add_module(builder, module, &err));
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(builder, &engine, &err));
    return engine;
}

static void host_callbacks(KagariSharedProgram *program, KagariHostTypeId *type) {
    HostCallbackProbe probe = {0};
    KagariRuntime *rt = kagari_program_create_runtime(program, NULL, false, &probe, NULL);
    CHECK(rt);
    unsigned releases = 0;
    HostObject loan = {.runtime = rt, .hp = 43, .releases = &releases};
    KagariVal out;
    const char *paths[] = {"capture", "install"};
    for (size_t i = 0; i < COUNT(paths); ++i) {
        KagariFunc *fn = NULL;
        OK(kagari_program_bind_func(program, text(paths[i]), KAGARI_CALL_SCOPED, NULL, &fn, &err));
        memset(&out, 0xa5, sizeof out);
        EXPECT(KAGARI_ERR_HOST_CALLBACK,
               kagari_runtime_call_scoped(rt, fn, type, &loan, NULL, 0, NULL, &out, &err));
        CHECK(!out.tag && !out.reserved && !out.as.root.actor_id);
        CHECK(!probe.entries && !probe.retained.actor_id);
        CHECK(loan.hp == 42 - (int32_t)i && loan.commits == i + 1 && releases == i + 1);
        kagari_func_free(fn);
    }

    /* Storing the array alone succeeds. Exporting a new closure after scope exit still fails. */
    KagariFunc *scoped = NULL;
    OK(kagari_program_bind_func(program, text("store"), KAGARI_CALL_SCOPED, NULL, &scoped, &err));
    OK(kagari_runtime_call_scoped(rt, scoped, type, &loan, NULL, 0, NULL, &out, &err));
    CHECK(out.tag == KAGARI_VAL_UNIT && !loan.drops);
    kagari_func_free(scoped);
    KagariFunc *reader = bind_checked(program, "reader", NULL, 0, KAGARI_VAL_CALLBACK);
    KagariFunc *publish = bind_checked(program, "publish_saved", NULL, 0, KAGARI_VAL_UNIT);
    KagariFunc *reads = bind_checked(program, "reads", NULL, 0, KAGARI_VAL_I32);
    rejected(rt, reader, NULL, 0, NULL, KAGARI_ERR_HOST_CALLBACK);
    rejected(rt, publish, NULL, 0, NULL, KAGARI_ERR_HOST_CALLBACK);
    CHECK(!probe.entries && !probe.retained.actor_id);
    check_i32(invoke(rt, reads, NULL, 0), 2);

    HostObject durable = {.runtime = rt, .hp = 47};
    KagariRegisteredHost *reg = NULL;
    OK(kagari_runtime_register_host(rt, type, &durable, host_drop, &reg, &err));
    KagariVal proxy = {.tag = KAGARI_VAL_HOST_OBJ};
    OK(kagari_runtime_root_host(rt, reg, &proxy.as.root, &err));
    uint32_t host = KAGARI_VAL_HOST_OBJ;
    KagariFunc *store = bind_checked(program, "store", &host, 1, KAGARI_VAL_UNIT);
    CHECK(invoke(rt, store, &proxy, 1).tag == KAGARI_VAL_UNIT);
    CHECK(kagari_root_drop(rt, proxy.as.root) == KAGARI_OK);
    KagariVal returned = invoke(rt, reader, NULL, 0);
    CHECK(returned.tag == KAGARI_VAL_CALLBACK);
    CHECK(invoke(rt, publish, NULL, 0).tag == KAGARI_VAL_UNIT && probe.entries == 1);
    KagariRoot retained = probe.retained;
    OK(kagari_runtime_call_callback(rt, returned.as.root, NULL, 0, NULL, &out, &err));
    check_i32(out, 47);
    OK(kagari_runtime_call_callback(rt, retained, NULL, 0, NULL, &out, &err));
    check_i32(out, 47);
    OK(kagari_runtime_remove_host(rt, reg, &err));
    CHECK(durable.drops == 1);
    kagari_registered_host_free(reg);

    /* Both export routes still work after revocation. Only the field read traps. */
    KagariVal revoked = invoke(rt, reader, NULL, 0);
    CHECK(revoked.tag == KAGARI_VAL_CALLBACK);
    CHECK(invoke(rt, publish, NULL, 0).tag == KAGARI_VAL_UNIT && probe.entries == 2);
    check_i32(invoke(rt, reads, NULL, 0), 4);
    KagariRoot hooks[] = {returned.as.root, retained, revoked.as.root, probe.retained};
    for (size_t i = 0; i < COUNT(hooks); ++i) {
        EXPECT(KAGARI_ERR_HOST_CALLBACK,
               kagari_runtime_call_callback(rt, hooks[i], NULL, 0, NULL, &out, &err));
        CHECK(!out.tag && !out.reserved && !out.as.u64);
        CHECK(kagari_root_drop(rt, hooks[i]) == KAGARI_OK);
    }
    check_i32(invoke(rt, reads, NULL, 0), 8);
    kagari_func_free(store);
    kagari_func_free(reader);
    kagari_func_free(publish);
    kagari_func_free(reads);
    kagari_runtime_free(rt);
    CHECK(durable.drops == 1 && !loan.drops);
}

static void host_objects(void) {
    KagariEngine *engine = host_engine();
    KagariSlice source = read_file(FIX "host.kgr");
    KagariSharedProgram *program = NULL, *foreign = NULL;
    OK(kagari_engine_compile_source(engine, source, NULL, &program, &err));
    OK(kagari_engine_compile_source(engine, source, NULL, &foreign, &err));
    release_file(source);
    kagari_engine_free(engine);
    KagariHostTypeId *type = NULL, *other = NULL;
    EXPECT(KAGARI_ERR_BIND, kagari_program_bind_host_type(program, text("game::Missing"), &type, &err));
    CHECK(!type);
    OK(kagari_program_bind_host_type(program, text("game::Actor"), &type, &err));
    OK(kagari_program_bind_host_type(program, text("game::Meter"), &other, &err));
    host_callbacks(program, type);
    KagariRuntime *a = actor(program, false), *b = actor(program, true), *c = actor(foreign, false);
    kagari_program_free(foreign);
    unsigned releases = 0, scoped_releases = 0;
    HostObject durable = {.runtime = a, .hp = 4, .releases = &releases};
    HostObject temporary = {.runtime = a, .hp = 7, .releases = &scoped_releases};
    KagariRegisteredHost *reg = NULL;
    STATE(kagari_runtime_register_host(c, type, &durable, host_drop, &reg, &err));
    CHECK(!reg && !durable.drops);
    kagari_runtime_free(c);
    OK(kagari_runtime_register_host(a, type, &durable, host_drop, &reg, &err));
    KagariRoot root;
    STATE(kagari_runtime_root_host(b, reg, &root, &err));
    STATE(kagari_runtime_remove_host(b, reg, &err));
    OK(kagari_runtime_root_host(a, reg, &root, &err));
    CHECK(kagari_root_drop(a, root) == KAGARI_OK && !durable.drops);
    OK(kagari_runtime_root_host(a, reg, &root, &err));
    uint32_t params[] = {KAGARI_VAL_HOST_OBJ, KAGARI_VAL_I32};
    KagariFunc *read = bind_checked(program, "read", params, 1, KAGARI_VAL_I32);
    KagariFunc *update = bind_checked(program, "update", params, 2, KAGARI_VAL_I32);
    KagariFunc *meter = bind_checked(program, "other", params, 1, KAGARI_VAL_I32);
    KagariFunc *echo = bind_checked(program, "echo", params, 1, KAGARI_VAL_HOST_OBJ);
    KagariFunc *scoped = NULL, *escape = NULL;
    OK(kagari_program_bind_func(program, text("update"), KAGARI_CALL_SCOPED, NULL, &scoped, &err));
    OK(kagari_program_bind_func(program, text("echo"), KAGARI_CALL_SCOPED, NULL, &escape, &err));
    kagari_program_free(program);
    KagariVal args[] = {{.tag = KAGARI_VAL_HOST_OBJ, .as.root = root},
                        {.tag = KAGARI_VAL_I32, .as.i64 = 18}};
    rejected(b, read, args, 1, NULL, KAGARI_ERR_INVALID_STATE);
    rejected(a, meter, args, 1, NULL, KAGARI_ERR_INVALID_ARGUMENT);
    check_i32(invoke(a, update, args, 2), 20);
    CHECK(durable.hp == 20 && durable.commits == 1 && releases == 1);
    KagariVal alias = invoke(a, echo, args, 1);
    CHECK(alias.tag == KAGARI_VAL_HOST_OBJ && alias.as.root.slot != root.slot);
    args[1].as.i64 = -1;
    rejected(a, update, args, 2, NULL, KAGARI_ERR_HOST_CALLBACK);
    CHECK(durable.hp == 20 && durable.commits == 1 && releases == 2);
    args[1].as.i64 = 12;
    KagariVal result;
    INVALID(kagari_runtime_call_scoped(a, scoped, other, &temporary, args + 1, 1, NULL, &result, &err));
    CHECK(!temporary.commits && !result.tag);
    EXPECT(KAGARI_ERR_BIND, kagari_runtime_call_scoped(a, update, type, &temporary, args + 1, 1, NULL, &result, &err));
    if (kagari_capabilities() & KAGARI_CAP_CANCELLATION) {
        temporary.cancel = kagari_cancel_new();
        CHECK(temporary.cancel);
        EXPECT(KAGARI_ERR_CANCELLED, kagari_runtime_call_scoped(a, scoped, type, &temporary, args + 1, 1,
                                                               temporary.cancel, &result, &err));
        CHECK(!result.tag && temporary.hp == 7 && !temporary.commits && scoped_releases == 1);
        kagari_cancel_free(temporary.cancel);
        temporary.cancel = NULL;
    }
    EXPECT(KAGARI_ERR_HOST_CALLBACK, kagari_runtime_call_scoped(a, escape, type, &temporary, NULL, 0, NULL, &result, &err));
    CHECK(!result.tag);
    OK(kagari_runtime_call_scoped(a, scoped, type, &temporary, args + 1, 1, NULL, &result, &err));
    check_i32(result, 14);
    CHECK(temporary.hp == 14 && temporary.commits == 1 && !temporary.drops);
    OK(kagari_runtime_remove_host(a, reg, &err));
    CHECK(durable.drops == 1);
    HostObject replacement = {.runtime = a, .hp = 3};
    KagariRegisteredHost *live = NULL;
    OK(kagari_runtime_register_host(a, other, &replacement, host_drop, &live, &err));
    STATE(kagari_runtime_remove_host(a, reg, &err));
    KagariRoot expired;
    STATE(kagari_runtime_root_host(a, reg, &expired, &err));
    CHECK(!expired.actor_id);
    rejected(a, read, args, 1, NULL, KAGARI_ERR_INVALID_STATE);
    rejected(a, read, &alias, 1, NULL, KAGARI_ERR_INVALID_STATE);
    CHECK(kagari_root_drop(a, root) == KAGARI_OK);
    CHECK(kagari_root_drop(a, alias.as.root) == KAGARI_OK);
    OK(kagari_runtime_root_host(a, live, &args[0].as.root, &err));
    check_i32(invoke(a, meter, args, 1), 103);
    kagari_registered_host_free(live);
    kagari_registered_host_free(reg);
    kagari_host_type_id_free(type);
    kagari_host_type_id_free(other);
    CHECK(!replacement.drops);
    kagari_func_free(read);
    kagari_func_free(update);
    kagari_func_free(meter);
    kagari_func_free(echo);
    kagari_func_free(scoped);
    kagari_func_free(escape);
    kagari_runtime_free(a);
    kagari_runtime_free(b);
    CHECK(durable.drops == 1 && replacement.drops == 1 && !temporary.drops);
}
