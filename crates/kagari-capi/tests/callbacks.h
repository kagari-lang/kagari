typedef struct {
    KagariRoot borrowed, retained;
    bool fail;
} CallbackProbe;

static KagariStatus visit_callback(void *data, KagariNativeCtx *ctx, const KagariVal *args,
                                    size_t argc, KagariVal *out, KagariError **error) {
    (void)error;
    CallbackProbe *probe = data;
    CHECK(kagari_ctx_actor_data(ctx) == probe);
    CHECK(argc == 2 && args[0].tag == KAGARI_VAL_CALLBACK);
    probe->borrowed = args[0].as.root;
    if (!probe->retained.actor_id)
        OK(kagari_ctx_root_retain(ctx, probe->borrowed, &probe->retained, &err));
    if (probe->fail) {
        EXPECT(KAGARI_ERR_RUNTIME_FAULT, kagari_ctx_call_callback(ctx, probe->borrowed, args + 1, 1, out, &err));
        *out = (KagariVal){.tag = KAGARI_VAL_I32, .as.i64 = 99};
    } else {
        OK(kagari_ctx_call_callback(ctx, probe->borrowed, args + 1, 1, out, &err));
        CHECK(kagari_ctx_actor_data(ctx) == probe);
    }
    return KAGARI_OK;
}

static void retained_callbacks(void) {
    KagariModuleBuilder *module = kagari_module_builder_new(text("game"));
    KagariEngineBuilder *builder = kagari_engine_builder_new();
    uint32_t params[] = {KAGARI_VAL_CALLBACK, KAGARI_VAL_I32};
    KagariSignatureDesc cb = {params + 1, 1, KAGARI_VAL_I32};
    KagariFnDesc desc = {text("visit"), {params, 2, KAGARI_VAL_I32}, KAGARI_EFFECT_CONTEXT, NULL, 0};
    CallbackProbe probe = {0};
    INVALID(kagari_module_add_fn(module, &desc, visit_callback, &probe, NULL, &err));
    desc.callbacks = &cb;
    desc.callback_count = 1;
    OK(kagari_module_add_fn(module, &desc, visit_callback, &probe, NULL, &err));
    OK(kagari_engine_builder_add_module(builder, module, &err));
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(builder, &engine, &err));
    KagariSlice source = read_file(FIX "callback.kgr");
    KagariSharedProgram *program = NULL;
    OK(kagari_engine_compile_source(engine, source, NULL, &program, &err));
    kagari_engine_free(engine);
    KagariRuntimeLimits small = {64 * 1024, 64 * 1024};
    KagariRuntime *rt = kagari_program_create_runtime(program, &small, false, &probe, NULL);
    CHECK(rt);
    KagariFunc *run = bind_checked(program, "run", params + 1, 1, KAGARI_VAL_I32);
    KagariVal arg = {.tag = KAGARI_VAL_I32, .as.i64 = 2}, out;
    check_i32(invoke(rt, run, &arg, 1), 13);
    STATE(kagari_runtime_call_callback(rt, probe.borrowed, &arg, 1, NULL, &out, &err));
    OK(kagari_runtime_call_callback(rt, probe.retained, &arg, 1, NULL, &out, &err));
    check_i32(out, 13);
    char *revision = malloc(source.len + 1);
    CHECK(revision);
    memcpy(revision, source.ptr, source.len);
    revision[source.len] = 0;
    char *named = strstr(revision, "    1");
    char *body = strstr(revision, "10 + version()");
    CHECK(named && body);
    named[4] = '2';
    body[0] = '3';
    OK(kagari_program_reload_source(program, text(revision), NULL, &err));
    free(revision);
    release_file(source);
    OK(kagari_runtime_call_callback(rt, probe.retained, &arg, 1, NULL, &out, &err));
    check_i32(out, 14);
    check_i32(invoke(rt, run, &arg, 1), 34);
    probe.fail = true;
    arg.as.i64 = 1000000;
    rejected(rt, run, &arg, 1, NULL, KAGARI_ERR_RUNTIME_FAULT);
    CHECK(kagari_root_drop(rt, probe.retained) == KAGARI_OK);
    STATE(kagari_runtime_call_callback(rt, probe.retained, &arg, 1, NULL, &out, &err));
    kagari_runtime_free(rt);
    kagari_func_free(run);
    kagari_program_free(program);
}
