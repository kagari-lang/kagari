/* Only the actor thread touches tasks, roots and runtimes. Workers own their
 * producer handles before the start gate opens, even during actor shutdown. */
_Static_assert(KAGARI_DRIVE_IDLE == 0 && KAGARI_DRIVE_RUNNABLE == 1 && KAGARI_DRIVE_WAITING == 2,
               "driver ABI");
_Static_assert(KAGARI_COMPLETE_ACCEPTED == 0 && KAGARI_COMPLETE_ALREADY_COMPLETED == 1 &&
               KAGARI_COMPLETE_RETIRED == 2 && KAGARI_VAL_BYTES == 19, "completion ABI");

/* Single-use signals: a second notification or destructor is a test failure. */
#ifdef _WIN32
typedef LONG AsyncFlag;

static void async_signal(AsyncFlag *flag) {
    CHECK(InterlockedExchange(flag, 1) == 0);
}

static bool async_seen(AsyncFlag *flag) {
    return InterlockedCompareExchange(flag, 0, 0) != 0;
}

static void async_wait(AsyncFlag *flag) {
    DWORD start = GetTickCount();
    while (!async_seen(flag)) {
        DWORD elapsed = GetTickCount() - start;
        CHECK(elapsed < 10000);
        if (elapsed < 16) SwitchToThread();
        else Sleep(1);
    }
}
#else
typedef bool AsyncFlag;
static pthread_mutex_t async_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t async_changed = PTHREAD_COND_INITIALIZER;

static void async_signal(AsyncFlag *flag) {
    CHECK(!pthread_mutex_lock(&async_lock));
    CHECK(!*flag);
    *flag = true;
    CHECK(!pthread_cond_broadcast(&async_changed));
    CHECK(!pthread_mutex_unlock(&async_lock));
}

static bool async_seen(AsyncFlag *flag) {
    CHECK(!pthread_mutex_lock(&async_lock));
    bool set = *flag;
    CHECK(!pthread_mutex_unlock(&async_lock));
    return set;
}

static void async_wait(AsyncFlag *flag) {
    struct timespec deadline;
    CHECK(!clock_gettime(CLOCK_REALTIME, &deadline));
    deadline.tv_sec += 10;
    CHECK(!pthread_mutex_lock(&async_lock));
    while (!*flag) CHECK(!pthread_cond_timedwait(&async_changed, &async_lock, &deadline));
    CHECK(!pthread_mutex_unlock(&async_lock));
}
#endif

typedef struct {
    KagariCompleter *completer;
    KagariCancel *token;
    int32_t value;
} AsyncPending;

typedef struct {
    KagariSharedProgram *program;
    KagariFunc *fetch;
    AsyncPending slots[3], string_slot;
} AsyncHost;

static const uint8_t async_input[] = {'a', 0, 0xe7, 0x8c, 0xab};
static const uint8_t async_reply[] = {0xc3, 0xa9, 0, 'b'};

static KagariStatus async_request(void *data, const KagariVal *args, size_t argc,
                                  const KagariCancel *producer_cancel, KagariCompleter *completer,
                                  KagariError **out_err) {
    (void)out_err;
    AsyncHost *host = data;
    CHECK(argc == 1 && args && !args[0].reserved && producer_cancel && completer);
    AsyncPending *slot = &host->string_slot;
    if (args[0].tag == KAGARI_VAL_BYTES) {
        CHECK(equal(args[0].as.bytes, (KagariSlice){async_input, sizeof async_input}));
    } else {
        CHECK(args[0].tag == KAGARI_VAL_I32 && args[0].as.i64 >= 0);
        CHECK((uint64_t)args[0].as.i64 < COUNT(host->slots));
        slot = &host->slots[(size_t)args[0].as.i64];
        slot->value = 40 + (int32_t)args[0].as.i64;
    }
    CHECK(!slot->completer && !slot->token);
    slot->completer = kagari_completer_retain(completer);
    slot->token = kagari_cancel_clone(producer_cancel);

    CHECK(slot->completer && slot->token && !kagari_cancel_is_cancelled(slot->token));
    return KAGARI_OK;
}

static void async_release(AsyncPending *slot) {
    CHECK(slot->completer && slot->token);
    kagari_completer_release(slot->completer);
    kagari_cancel_free(slot->token);
    *slot = (AsyncPending){0};
}

typedef enum { ASYNC_RESOLVE, ASYNC_CANCEL, ASYNC_REJECT, ASYNC_BYTES } AsyncAction;

typedef struct {
#ifdef _WIN32
    HANDLE thread;
#else
    pthread_t thread;
#endif
    AsyncPending *slot;
    AsyncAction action;
    AsyncFlag *go;
    AsyncFlag ready, done;
    bool cancelled;
    uint32_t outcome;
} AsyncWorker;

#ifdef _WIN32
static DWORD WINAPI async_work(void *data) {
#else
static void *async_work(void *data) {
#endif
    AsyncWorker *worker = data;
    AsyncPending *slot = worker->slot;
    KagariCompleter *c = kagari_completer_retain(slot->completer);
    KagariCancel *token = kagari_cancel_clone(slot->token);
    KagariVal val = {.tag = KAGARI_VAL_I32, .as.i64 = slot->value};
    CHECK(c && token);
    worker->cancelled = kagari_cancel_is_cancelled(token);
    async_signal(&worker->ready);
    async_wait(worker->go);
    uint32_t outcome = UINT32_MAX;
    switch (worker->action) {
    case ASYNC_RESOLVE:
        OK(kagari_completer_resolve_val(c, val, &outcome, &err));
        break;
    case ASYNC_CANCEL:
        OK(kagari_completer_cancel(c, &outcome, &err));
        break;
    case ASYNC_REJECT: {
        char message[] = "worker refused request";
        OK(kagari_completer_reject(c, text(message), &outcome, &err));
        memset(message, 0, sizeof message);
        break;
    }
    case ASYNC_BYTES: {
        uint8_t buf[sizeof async_reply];
        memcpy(buf, async_reply, sizeof buf);
        KagariSlice bytes = {buf, sizeof buf};
        OK(kagari_completer_resolve_bytes(c, bytes, &outcome, &err));
        memset(buf, 0, sizeof buf);
        break;
    }
    }
    kagari_completer_release(c);
    kagari_cancel_free(token);
    worker->outcome = outcome;
    async_signal(&worker->done);
    return 0;
}

static void async_start(AsyncWorker *worker, AsyncPending *slot, AsyncAction action, AsyncFlag *go) {
    CHECK(slot->completer && slot->token);
    *worker = (AsyncWorker){.slot = slot, .action = action, .go = go};
#ifdef _WIN32
    worker->thread = CreateThread(NULL, 0, async_work, worker, 0, NULL);
    CHECK(worker->thread);
#else
    CHECK(!pthread_create(&worker->thread, NULL, async_work, worker));
#endif
    async_wait(&worker->ready);
}

static uint32_t async_join(AsyncWorker *worker) {
#ifdef _WIN32
    CHECK(WaitForSingleObject(worker->thread, 10000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(worker->thread));
#else
    async_wait(&worker->done);
    CHECK(!pthread_join(worker->thread, NULL));
#endif
    return worker->outcome;
}

static void async_complete(AsyncPending *slot, AsyncAction action, uint32_t expected) {
    AsyncWorker worker;
    AsyncFlag go = 0;
    async_start(&worker, slot, action, &go);
    CHECK(worker.cancelled == (expected == KAGARI_COMPLETE_RETIRED));
    async_signal(&go);
    CHECK(async_join(&worker) == expected);
}

static void async_drive(KagariRuntime *rt, uint32_t expected) {
    uint32_t state = UINT32_MAX;
    for (int turn = 0; turn < 128; ++turn) {
        OK(kagari_runtime_drive_ready(rt, &state, &err));
        if (state != KAGARI_DRIVE_RUNNABLE) break;
    }
    CHECK(state == expected);
}

static KagariTask *async_submit(KagariRuntime *rt, KagariFunc *fn, KagariVal arg,
                                const KagariCancel *admit) {
    KagariTask *task = NULL;
    OK(kagari_runtime_submit(rt, fn, &arg, 1, admit, &task, &err));
    CHECK(task);
    return task;
}

static KagariTask *async_park(AsyncHost *host, KagariRuntime *rt) {
    KagariVal arg = {.tag = KAGARI_VAL_I32, .as.i64 = 0};
    KagariTask *task = async_submit(rt, host->fetch, arg, NULL);
    async_drive(rt, KAGARI_DRIVE_WAITING);
    CHECK(host->slots[0].completer);
    return task;
}

static void async_poll(KagariRuntime *rt, KagariTask *task, bool expected) {
    bool ready = !expected;
    OK(kagari_task_poll(rt, task, &ready, &err));
    CHECK(ready == expected);
}

static KagariVal async_take(KagariRuntime *rt, KagariTask *task, uint32_t expected) {
    async_poll(rt, task, true);
    KagariVal result, again;
    KagariError *error = NULL;
    uint32_t got = kagari_task_take_result(rt, task, &result, &error);
    if (expected == KAGARI_ERR_HOST_CALLBACK && error) {
        KagariSlice message = kagari_error_message(error), reason = text("worker refused request");
        size_t i = 0;
        while (i + reason.len <= message.len && memcmp(message.ptr + i, reason.ptr, reason.len)) ++i;
        CHECK(i + reason.len <= message.len);
    }
    status(got, expected, error, "kagari_task_take_result", __LINE__);
    CHECK(!result.reserved);
    if (expected != KAGARI_OK) CHECK(!result.tag && !result.as.u64);
    STATE(kagari_task_take_result(rt, task, &again, &err));
    kagari_task_free(rt, task);
    return result;
}

typedef struct {
    bool block;
    AsyncFlag entered, resume, leaving, dropped;
} AsyncWake;

static void async_wake(void *data) {
    AsyncWake *wake = data;
    CHECK(!async_seen(&wake->dropped));
    async_signal(&wake->entered);
    if (wake->block) async_wait(&wake->resume);
    CHECK(!async_seen(&wake->dropped));
    async_signal(&wake->leaving);
}

static void async_drop_wake(void *data) {
    AsyncWake *wake = data;
    CHECK(!async_seen(&wake->entered) || async_seen(&wake->leaving));
    async_signal(&wake->dropped);
}

static void async_arm(KagariRuntime *rt, AsyncWake *wake) {
    OK(kagari_runtime_set_waker(rt, async_wake, wake, async_drop_wake, &err));
}

static void async_partial(AsyncHost *host) {
    KagariRuntime *rt = actor(host->program, false), *other = actor(host->program, true);
    AsyncPending *slots = host->slots;
    KagariVal arg = {.tag = KAGARI_VAL_I32, .as.i64 = 0}, out;
    KagariCancel *admit = kagari_cancel_new();
    CHECK(admit);
    kagari_cancel_trigger(admit);
    KagariTask *denied = NULL;
    EXPECT(KAGARI_ERR_CANCELLED, kagari_runtime_submit(rt, host->fetch, &arg, 1, admit, &denied, &err));
    CHECK(!denied);
    kagari_cancel_free(admit);
    async_drive(rt, KAGARI_DRIVE_IDLE);
    CHECK(!slots[0].completer);

    admit = kagari_cancel_new();
    CHECK(admit);
    KagariTask *first = async_submit(rt, host->fetch, arg, admit);
    kagari_cancel_trigger(admit);
    kagari_cancel_free(admit);
    arg.as.i64 = 1;
    KagariTask *second = async_submit(rt, host->fetch, arg, NULL);
    arg.as.i64 = 2;
    KagariTask *third = async_submit(rt, host->fetch, arg, NULL);
    async_drive(rt, KAGARI_DRIVE_WAITING);
    CHECK(slots[0].completer && slots[1].completer && slots[2].completer);
    async_poll(rt, first, false);
    STATE(kagari_task_take_result(rt, first, &out, &err));
    bool ready = true;
    STATE(kagari_task_poll(other, first, &ready, &err));
    CHECK(!ready);
    STATE(kagari_task_cancel(other, first, &err));
    STATE(kagari_task_take_result(other, first, &out, &err));
    kagari_runtime_free(other);

    AsyncWake replaced = {0}, once = {0}, queued = {0}, rearmed = {0};
    async_arm(rt, &replaced);
    async_arm(rt, &once);
    CHECK(async_seen(&replaced.dropped) && !async_seen(&replaced.entered));
    CHECK(!async_seen(&once.entered));
    async_complete(slots + 1, ASYNC_RESOLVE, KAGARI_COMPLETE_ACCEPTED);
    CHECK(async_seen(&once.leaving));
    async_complete(slots + 1, ASYNC_RESOLVE, KAGARI_COMPLETE_ALREADY_COMPLETED);
    async_complete(slots + 1, ASYNC_CANCEL, KAGARI_COMPLETE_ALREADY_COMPLETED);
    async_poll(rt, second, false);
    async_drive(rt, KAGARI_DRIVE_WAITING);
    async_poll(rt, first, false);
    async_poll(rt, third, false);
    check_i32(async_take(rt, second, KAGARI_OK), 42);
    async_release(slots + 1);

    /* No re-arm yet: the old callback must not fire again. Arming after
     * publication must notice the queued work without another producer. */
    async_complete(slots + 2, ASYNC_RESOLVE, KAGARI_COMPLETE_ACCEPTED);
    async_arm(rt, &queued);
    CHECK(async_seen(&queued.leaving));
    async_drive(rt, KAGARI_DRIVE_WAITING);
    check_i32(async_take(rt, third, KAGARI_OK), 43);
    async_release(slots + 2);
    async_arm(rt, &rearmed);
    async_drive(rt, KAGARI_DRIVE_WAITING);
    CHECK(!async_seen(&rearmed.entered));
    async_complete(slots, ASYNC_RESOLVE, KAGARI_COMPLETE_ACCEPTED);
    CHECK(async_seen(&rearmed.leaving));
    async_drive(rt, KAGARI_DRIVE_IDLE);
    check_i32(async_take(rt, first, KAGARI_OK), 41);
    async_release(slots);
    kagari_runtime_free(rt);
    CHECK(async_seen(&once.dropped) && async_seen(&queued.dropped) && async_seen(&rearmed.dropped));
}

static void async_payloads(AsyncHost *host, KagariFunc *reply) {
    KagariRuntime *rt = actor(host->program, false);
    AsyncPending *slot = &host->string_slot;
    KagariSlice input = {async_input, sizeof async_input};
    KagariVal arg = {.tag = KAGARI_VAL_ROOT};
    OK(kagari_string_new(rt, input, &arg.as.root, &err));
    KagariTask *task = async_submit(rt, reply, arg, NULL);
    async_drive(rt, KAGARI_DRIVE_WAITING);
    OK(kagari_task_cancel(rt, task, &err));
    async_drive(rt, KAGARI_DRIVE_IDLE);
    async_take(rt, task, KAGARI_ERR_CANCELLED);
    async_complete(slot, ASYNC_BYTES, KAGARI_COMPLETE_RETIRED);
    async_release(slot);

    task = async_submit(rt, reply, arg, NULL);
    async_drive(rt, KAGARI_DRIVE_WAITING);
    CHECK(slot->completer);
    uint32_t outcome = UINT32_MAX;
    INVALID(kagari_completer_resolve_val(slot->completer, arg, &outcome, &err));
    CHECK(outcome == 0);
    KagariVal forged = arg;
    forged.tag = KAGARI_VAL_HOST_OBJ;
    INVALID(kagari_completer_resolve_val(slot->completer, forged, &outcome, &err));
    forged.tag = KAGARI_VAL_CALLBACK;
    INVALID(kagari_completer_resolve_val(slot->completer, forged, &outcome, &err));
    check_string(rt, arg.as.root, input);
    CHECK(kagari_root_drop(rt, arg.as.root) == KAGARI_OK);
    INVALID(kagari_completer_resolve_bytes(slot->completer, bad, &outcome, &err));
    INVALID(kagari_completer_resolve_bytes(slot->completer, text("\xff"), &outcome, &err));
    async_drive(rt, KAGARI_DRIVE_WAITING);
    async_complete(slot, ASYNC_BYTES, KAGARI_COMPLETE_ACCEPTED);
    async_complete(slot, ASYNC_BYTES, KAGARI_COMPLETE_ALREADY_COMPLETED);
    async_release(slot);
    async_drive(rt, KAGARI_DRIVE_IDLE);
    KagariVal result = async_take(rt, task, KAGARI_OK);
    CHECK(result.tag == KAGARI_VAL_ROOT);
    check_string(rt, result.as.root, (KagariSlice){async_reply, sizeof async_reply});
    CHECK(kagari_root_drop(rt, result.as.root) == KAGARI_OK);

    slot = host->slots;
    task = async_park(host, rt);
    KagariVal wrong = {.tag = KAGARI_VAL_I64, .as.i64 = 42};
    INVALID(kagari_completer_resolve_val(slot->completer, wrong, &outcome, &err));
    wrong.tag = KAGARI_VAL_I32;
    wrong.as.i64 = INT64_MAX;
    INVALID(kagari_completer_resolve_val(slot->completer, wrong, &outcome, &err));
    INVALID(kagari_completer_resolve_bytes(slot->completer, text("42"), &outcome, &err));
    async_complete(slot, ASYNC_REJECT, KAGARI_COMPLETE_ACCEPTED);
    async_complete(slot, ASYNC_RESOLVE, KAGARI_COMPLETE_ALREADY_COMPLETED);
    async_release(slot);
    async_drive(rt, KAGARI_DRIVE_IDLE);
    async_take(rt, task, KAGARI_ERR_HOST_CALLBACK);

    task = async_park(host, rt);
    async_complete(slot, ASYNC_CANCEL, KAGARI_COMPLETE_ACCEPTED);
    CHECK(kagari_cancel_is_cancelled(slot->token));
    OK(kagari_completer_cancel(slot->completer, &outcome, &err));
    CHECK(outcome == KAGARI_COMPLETE_ALREADY_COMPLETED);
    async_release(slot);
    async_drive(rt, KAGARI_DRIVE_IDLE);
    async_take(rt, task, KAGARI_ERR_CANCELLED);
    kagari_runtime_free(rt);
}

static void async_cancellation(AsyncHost *host) {
    KagariRuntime *rt = actor(host->program, false);
    AsyncPending *slot = host->slots;
    KagariVal arg = {.tag = KAGARI_VAL_I32, .as.i64 = 0};
    KagariTask *task = async_submit(rt, host->fetch, arg, NULL);
    OK(kagari_task_cancel(rt, task, &err));
    async_drive(rt, KAGARI_DRIVE_IDLE);
    async_take(rt, task, KAGARI_ERR_CANCELLED);
    CHECK(!slot->completer);

    task = async_park(host, rt);
    async_complete(slot, ASYNC_RESOLVE, KAGARI_COMPLETE_ACCEPTED);
    OK(kagari_task_cancel(rt, task, &err));
    async_drive(rt, KAGARI_DRIVE_IDLE);
    async_take(rt, task, KAGARI_ERR_CANCELLED);
    async_release(slot);

    /* Abandonment of the last producer must not strand a parked task. */
    task = async_park(host, rt);
    async_release(slot);
    async_drive(rt, KAGARI_DRIVE_IDLE);
    async_take(rt, task, KAGARI_ERR_CANCELLED);
    kagari_runtime_free(rt);
}

static void async_in_flight(AsyncHost *host) {
    KagariRuntime *rt = actor(host->program, false);
    async_park(host, rt);
    AsyncWake wake = {.block = true};
    async_arm(rt, &wake);
    AsyncWorker worker;
    AsyncFlag go = 0;
    async_start(&worker, host->slots, ASYNC_RESOLVE, &go);
    async_release(host->slots);
    async_signal(&go);
    async_wait(&wake.entered);
    /* Destruction owns the outstanding task, not the active wake's userdata. */
    kagari_runtime_free(rt);
    CHECK(!async_seen(&wake.dropped));
    async_signal(&wake.resume);
    CHECK(async_join(&worker) == KAGARI_COMPLETE_ACCEPTED);
    CHECK(async_seen(&wake.leaving) && async_seen(&wake.dropped));
}

static void async_retirement(AsyncHost *host, bool shutdown, bool race) {
    KagariRuntime *rt = actor(host->program, false);
    KagariTask *task = async_park(host, rt);
    AsyncPending *slot = host->slots;
    AsyncWorker worker;
    AsyncFlag go = 0;
    if (race) {
        async_start(&worker, slot, ASYNC_RESOLVE, &go);
        async_signal(&go);
    }
    if (shutdown) {
        kagari_runtime_free(rt);
    } else {
        OK(kagari_task_cancel(rt, task, &err));
        async_drive(rt, KAGARI_DRIVE_IDLE);
        /* Even an accepted reply was only queued: no continuation ran. */
        async_take(rt, task, KAGARI_ERR_CANCELLED);
    }
    if (race) {
        uint32_t outcome = async_join(&worker);
        CHECK(outcome == KAGARI_COMPLETE_ACCEPTED || outcome == KAGARI_COMPLETE_RETIRED);
        if (outcome == KAGARI_COMPLETE_RETIRED) CHECK(kagari_cancel_is_cancelled(slot->token));
    } else {
        CHECK(kagari_cancel_is_cancelled(slot->token));
        async_complete(slot, ASYNC_RESOLVE, KAGARI_COMPLETE_RETIRED);
    }
    async_release(slot);
    if (!shutdown) kagari_runtime_free(rt);
}

static void async_compete(AsyncHost *host) {
    KagariRuntime *rt = actor(host->program, false);
    KagariTask *task = async_park(host, rt);
    AsyncWorker resolve, cancel;
    AsyncFlag go = 0;
    async_start(&resolve, host->slots, ASYNC_RESOLVE, &go);
    async_start(&cancel, host->slots, ASYNC_CANCEL, &go);
    async_release(host->slots);
    async_signal(&go);
    uint32_t a = async_join(&resolve), b = async_join(&cancel);
    CHECK((a == KAGARI_COMPLETE_ACCEPTED && b == KAGARI_COMPLETE_ALREADY_COMPLETED) ||
          (b == KAGARI_COMPLETE_ACCEPTED && a == KAGARI_COMPLETE_ALREADY_COMPLETED));
    async_drive(rt, KAGARI_DRIVE_IDLE);
    if (a == KAGARI_COMPLETE_ACCEPTED) check_i32(async_take(rt, task, KAGARI_OK), 41);
    else async_take(rt, task, KAGARI_ERR_CANCELLED);
    kagari_runtime_free(rt);
}

static void async_tasks(void) {
    AsyncHost host = {0};
    KagariModuleBuilder *module = kagari_module_builder_new(text("game"));
    KagariEngineBuilder *builder = kagari_engine_builder_new();
    CHECK(module && builder);
    uint32_t i32 = KAGARI_VAL_I32, string_type = KAGARI_TYPE_STRING;
    KagariFnDesc number = {text("request"), {&i32, 1, i32}, KAGARI_EFFECT_CONTEXT, NULL, 0};
    KagariFnDesc string = {text("translate"), {&string_type, 1, string_type}, KAGARI_EFFECT_CONTEXT, NULL, 0};
    OK(kagari_module_add_pending_fn(module, &number, async_request, &host, NULL, &err));
    OK(kagari_module_add_pending_fn(module, &string, async_request, &host, NULL, &err));
    OK(kagari_engine_builder_add_module(builder, module, &err));
    KagariEngine *engine = NULL;
    OK(kagari_engine_build(builder, &engine, &err));
    KagariSlice source = read_file(FIX "async.kgr");
    OK(kagari_engine_compile_source(engine, source, NULL, &host.program, &err));
    release_file(source);
    kagari_engine_free(engine);
    KagariFunc *reply = NULL;
    OK(kagari_program_bind_func(host.program, text("fetch"), KAGARI_CALL_ASYNC,
                                &number.signature, &host.fetch, &err));
    OK(kagari_program_bind_func(host.program, text("reply"), KAGARI_CALL_ASYNC,
                                &string.signature, &reply, &err));
    CHECK(host.fetch && reply);
    async_partial(&host);
    async_payloads(&host, reply);
    async_cancellation(&host);
    async_in_flight(&host);
    async_retirement(&host, false, false);
    async_retirement(&host, true, false);
    for (int round = 0; round < 32; ++round) {
        async_compete(&host);
        async_retirement(&host, false, true);
        async_retirement(&host, true, true);
    }
    kagari_func_free(reply);
    kagari_func_free(host.fetch);
    kagari_program_free(host.program);
}
