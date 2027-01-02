/* Included by ffi01.c; array_loans runs only with source compilation enabled. */
typedef struct {
    uint32_t kind;
    unsigned visits;
} ArrayWidth;

static KagariStatus array_width(void *data, const void *read, void *write, size_t count) {
    ArrayWidth *width = data;
    CHECK(count == 2 && width->visits < 2);
    CHECK(width->visits++ == 0 ? (write && !read) : (read && !write));
#define ARRAY_CASE(tag, type, first, last) case tag: { \
        const type *values = read ? read : write; \
        CHECK(values[0] == (first) && values[1] == (write ? (last) : (first))); \
        if (write) ((type *)write)[1] = (first); \
        break; \
    }
    switch (width->kind) {
        ARRAY_CASE(KAGARI_VAL_I8, int8_t, -1, 2)
        ARRAY_CASE(KAGARI_VAL_I16, int16_t, -1, 2)
        ARRAY_CASE(KAGARI_VAL_I32, int32_t, -1, 2)
        ARRAY_CASE(KAGARI_VAL_I64, int64_t, -1, 2)
        ARRAY_CASE(KAGARI_VAL_U8, uint8_t, 1, 2)
        ARRAY_CASE(KAGARI_VAL_U16, uint16_t, 1, 2)
        ARRAY_CASE(KAGARI_VAL_U32, uint32_t, 1, 2)
        ARRAY_CASE(KAGARI_VAL_U64, uint64_t, 1, 2)
        ARRAY_CASE(KAGARI_VAL_F32, float, 1.5f, 2.5f)
        ARRAY_CASE(KAGARI_VAL_F64, double, 1.5, 2.5)
        default: CHECK(false);
    }
#undef ARRAY_CASE
    return KAGARI_OK;
}

static KagariStatus unexpected_array(void *data, const void *read, void *write, size_t count) {
    (void)data;
    (void)read;
    (void)write;
    (void)count;
    CHECK(false);
    return KAGARI_OK;
}

typedef struct {
    KagariRuntime *rt;
    KagariRoot alias;
    KagariFunc *make;
    size_t count;
    unsigned visits;
} ArrayProbe;

static KagariStatus probe_array(void *data, const void *read, void *write, size_t count) {
    ArrayProbe *probe = data;
    CHECK(count == probe->count);
    CHECK(probe->visits++ == 0 ? (read && !write) : (write && !read));
    KagariRuntime *rt = probe->rt;
    if (count && write) ((int32_t *)write)[1] = 41;
    STATE(kagari_array_with_slice(rt, probe->alias, KAGARI_VAL_I32, true, unexpected_array, NULL, &err));
    STATE(kagari_array_with_slice(rt, probe->alias, KAGARI_VAL_I32, false, unexpected_array, NULL, &err));
    CHECK(kagari_root_drop(rt, probe->alias) == KAGARI_ERR_INVALID_STATE);
    rejected(rt, probe->make, NULL, 0, NULL, KAGARI_ERR_INVALID_STATE);
    kagari_runtime_free(rt);
    if (count && read) CHECK(((const int32_t *)read)[1] == 2);
    return write ? KAGARI_ERR_INVALID_ARGUMENT : KAGARI_OK;
}

static void array_loans(void) {
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(kagari_engine_builder_new(), &engine, &err));
    KagariSlice source = read_file(FIX "array.kgr");
    KagariSharedProgram *p = NULL;
    OK(kagari_engine_compile_source(engine, source, NULL, &p, &err));
    release_file(source);
    kagari_engine_free(engine);
    KagariRuntime *rt = actor(p, false), *other = actor(p, true);
    static const struct { const char *name; uint32_t kind; } widths[] = {
        {"signed8", KAGARI_VAL_I8}, {"signed16", KAGARI_VAL_I16},
        {"signed32", KAGARI_VAL_I32}, {"signed64", KAGARI_VAL_I64},
        {"unsigned8", KAGARI_VAL_U8}, {"unsigned16", KAGARI_VAL_U16},
        {"unsigned32", KAGARI_VAL_U32}, {"unsigned64", KAGARI_VAL_U64},
        {"float32", KAGARI_VAL_F32}, {"float64", KAGARI_VAL_F64},
    };
    for (size_t i = 0; i < COUNT(widths); ++i) {
        KagariFunc *make = bind_checked(p, widths[i].name, NULL, 0, KAGARI_TYPE_ARRAY);
        KagariVal array = invoke(rt, make, NULL, 0);
        CHECK(array.tag == KAGARI_VAL_ROOT);
        ArrayWidth width = {widths[i].kind, 0};
        OK(kagari_array_with_slice(rt, array.as.root, width.kind, true, array_width, &width, &err));
        OK(kagari_array_with_slice(rt, array.as.root, width.kind, false, array_width, &width, &err));
        CHECK(width.visits == 2);
        CHECK(kagari_root_drop(rt, array.as.root) == KAGARI_OK);
        kagari_func_free(make);
    }

    KagariRoot string;
    OK(kagari_string_new(rt, empty, &string, &err));
    INVALID(kagari_array_with_slice(rt, string, KAGARI_VAL_U8, false, unexpected_array, NULL, &err));
    CHECK(kagari_root_drop(rt, string) == KAGARI_OK);
    uint32_t params[] = {KAGARI_TYPE_ARRAY, KAGARI_TYPE_ARRAY};
    KagariFunc *update = bind_checked(p, "update", params, COUNT(params), KAGARI_VAL_I32);
    KagariFunc *make = bind_checked(p, "empty_array", NULL, 0, KAGARI_TYPE_ARRAY);
    for (unsigned i = 0; i < 2; ++i) {
        KagariVal value = i ? invoke(rt, make, NULL, 0) : entry(rt, false);
        CHECK(value.tag == KAGARI_VAL_ROOT);
        KagariRoot root = value.as.root;
        ArrayProbe probe = {rt, {0}, make, i ? 0u : 2u, 0};
        OK(kagari_root_clone(rt, root, &probe.alias, &err));
        STATE(kagari_array_with_slice(other, root, KAGARI_VAL_I32, false, unexpected_array, NULL, &err));
        INVALID(kagari_array_with_slice(rt, root, KAGARI_VAL_I32, true, NULL, NULL, &err));
        const uint32_t wrong[] = {KAGARI_VAL_U32, KAGARI_VAL_F32, KAGARI_VAL_BOOL,
                                  KAGARI_VAL_CHAR, KAGARI_TYPE_ARRAY, UINT32_MAX};
        for (size_t j = 0; j < COUNT(wrong); ++j) {
            INVALID(kagari_array_with_slice(rt, root, wrong[j], true, unexpected_array, NULL, &err));
        }
        OK(kagari_array_with_slice(rt, root, KAGARI_VAL_I32, false, probe_array, &probe, &err));
        EXPECT(KAGARI_ERR_HOST_CALLBACK,
               kagari_array_with_slice(rt, root, KAGARI_VAL_I32, true, probe_array, &probe, &err));
        CHECK(probe.visits == 2);
        CHECK(kagari_root_drop(rt, root) == KAGARI_OK);
        STATE(kagari_array_with_slice(rt, root, KAGARI_VAL_I32, false, unexpected_array, NULL, &err));
        if (probe.count) {
            value.as.root = probe.alias;
            KagariVal pair[] = {value, value};
            check_i32(invoke(rt, update, pair, COUNT(pair)), 42);
        }
        CHECK(kagari_root_drop(rt, probe.alias) == KAGARI_OK);
    }
    kagari_func_free(make);
    kagari_func_free(update);
    kagari_runtime_free(other);
    kagari_runtime_free(rt);
    kagari_program_free(p);
}
