// Included by main.cpp inside the test namespace. Workers own detached
// endpoints; all task observations and all coroutine resumes stay on the actor.
struct Pending {
    std::optional<Completer<int32_t>> done;
    std::optional<CancelToken> token;
};

struct Requests {
    std::array<Pending, 3> ids;
    std::optional<Completer<std::string>> reply;
    std::string input;

    SharedProgram program(std::string source = fixture("async")) {
        ModuleBuilder m("game");
        m.add_async_fn("request", [this](int32_t id, CancelToken token, Completer<int32_t> done) {
            if (id < 0) throw std::runtime_error("request refused");
            CHECK(id < 3 && !token.is_cancelled());
            auto& slot = ids[static_cast<size_t>(id)];
            CHECK(!slot.done);
            slot.token.emplace(std::move(token));
            slot.done.emplace(std::move(done));
        }).value();
        m.add_async_fn<std::string(std::string)>("translate", [this](auto s, CancelToken token, auto done) {
            CHECK(!token.is_cancelled());
            input = std::move(s);
            reply.emplace(std::move(done));
        }).value();
        return install(std::move(m)).compile_source(source).value();
    }
};

template<class Driver> void drive(Driver& driver, DriveStatus expected) {
    for (int turn = 0; turn < 128; ++turn) {
        auto status = driver.drive_ready().value();
        if (status == DriveStatus::Runnable) continue;
        CHECK(status == expected);
        return;
    }
    CHECK(false);
}

struct Async {
    Requests requests;
    SharedProgram p = requests.program();
    Func fetch = p.bind<int32_t(int32_t)>("fetch", CallKind::Async).value();
    Func reply = p.bind<std::string(std::string)>("reply", CallKind::Async).value();

    Task park(Runtime& r) {
        auto task = r.submit(fetch, {0}).value();
        drive(r, DriveStatus::Waiting);
        CHECK(requests.ids[0].done && !task.poll(r).value());
        return task;
    }
};

void notifications(Async& h) {
    auto a = h.p.create_runtime().value(), b = h.p.create_runtime().value();
    CancelToken denied;
    denied.trigger();
    rejected(a.submit(h.fetch, {0}, &denied), cancelled);
    drive(a, DriveStatus::Idle);
    CancelToken admit;
    auto original = a.submit(h.fetch, {0}, &admit).value();
    auto first = std::move(original);
    rejected(original.poll(a), state);
    rejected(original.cancel(a), state);
    rejected(original.take_result(a), state);
    admit.trigger();
    auto second = a.submit(h.fetch, {1}).value(), third = a.submit(h.fetch, {2}).value();
    auto& slots = h.requests.ids;
    CHECK(!slots[0].done && !slots[1].done && !slots[2].done);
    drive(a, DriveStatus::Waiting);
    CHECK(slots[0].done && slots[1].done && slots[2].done);
    rejected(first.take_result(a), state);
    rejected(first.poll(b), state);
    rejected(first.cancel(b), state);
    rejected(first.take_result(b), state);
    int drops = 0;
    std::atomic<int> wakes{0};
    a.set_waker([owner = std::make_unique<Tracked>(drops)] { CHECK(!owner); }).value();
    a.set_waker([&] { ++wakes; }).value();
    CHECK(drops == 1 && wakes == 0);
    std::jthread worker([reply = slots[1].done->retain()] {
        CHECK(reply.resolve(41).value() == Completion::Accepted);
    });
    worker.join();
    CHECK(wakes == 1 && !second.poll(a).value());
    CHECK(slots[1].done->cancel().value() == Completion::AlreadyCompleted);
    drive(a, DriveStatus::Waiting);
    CHECK(!first.poll(a).value() && second.poll(a).value() && !third.poll(a).value());
    CHECK(number(second.take_result(a)) == 42);
    rejected(second.take_result(a), state);
    CHECK(slots[2].done->resolve(42).value() == Completion::Accepted && wakes == 1);
    a.set_waker([&] { ++wakes; throw 1; }).value(); // queued work: synchronous notification
    CHECK(wakes == 2);
    drive(a, DriveStatus::Waiting);
    CHECK(number(third.take_result(a)) == 43);
    a.set_waker([&] { ++wakes; }).value();
    drive(a, DriveStatus::Waiting);
    CHECK(wakes == 2 && slots[0].done->resolve(40).value() == Completion::Accepted && wakes == 3);
    drive(a, DriveStatus::Idle);
    CHECK(number(first.take_result(a)) == 41);
    slots = {};
}

void payloads(Async& h) {
    auto a = h.p.create_runtime().value();
    auto input = "a\0\xe7\x8c\xab"s, reply = "\xc3\xa9\0b"s;
    auto text = a.string(input).value();
    auto task = a.submit(h.reply, {text}).value();
    text.drop(a).value();
    drive(a, DriveStatus::Waiting);
    CHECK(h.requests.input == input && h.requests.reply);
    rejected(h.requests.reply->resolve("\xff"), invalid);
    std::jthread worker([endpoint = h.requests.reply->retain(), reply] {
        CHECK(endpoint.resolve(reply).value() == Completion::Accepted);
        CHECK(endpoint.resolve(reply).value() == Completion::AlreadyCompleted);
    });
    worker.join();
    h.requests.reply.reset();
    drive(a, DriveStatus::Idle);
    CHECK(task.take_result(a).value().root().string(a).value() == reply);
    auto fail = h.park(a);
    auto& slot = h.requests.ids[0];
    CHECK(slot.done->reject("worker refused request").value() == Completion::Accepted);
    CHECK(slot.done->resolve(42).value() == Completion::AlreadyCompleted);
    drive(a, DriveStatus::Idle);
    CHECK(rejected(fail.take_result(a), host_error).message.find("worker refused request") != std::string::npos);
    rejected(fail.take_result(a), state);
    slot = {};
    auto thrown = a.submit(h.fetch, {-1}).value();
    drive(a, DriveStatus::Idle);
    rejected(thrown.take_result(a), host_error);
}

void cancel_tasks(Async& h) {
    auto a = h.p.create_runtime().value();
    auto& slot = h.requests.ids[0];
    auto before_start = a.submit(h.fetch, {0}).value();
    before_start.cancel(a).value();
    drive(a, DriveStatus::Idle);
    rejected(before_start.take_result(a), cancelled);
    CHECK(!slot.done);
    for (int mode = 0; mode < 4; ++mode) {
        auto task = h.park(a);
        if (mode == 0) slot.done.reset(); // last reference abandoned
        if (mode == 1) CHECK(slot.done->cancel().value() == Completion::Accepted && slot.token->is_cancelled());
        if (mode == 2) CHECK(slot.done->resolve(42).value() == Completion::Accepted);
        if (mode >= 2) task.cancel(a).value();
        drive(a, DriveStatus::Idle);
        rejected(task.take_result(a), cancelled);
        rejected(task.poll(a), state);
        if (mode == 3) CHECK(slot.token->is_cancelled() && slot.done->resolve(0).value() == Completion::Retired);
        slot = {};
    }
    {
        auto ignored = h.park(a);
        CHECK(!ignored.poll(a).value());
    }
    CHECK(slot.done->resolve(0).value() == Completion::Accepted);
    drive(a, DriveStatus::Idle);
    slot = {};
}

void compete(Async& h) {
    auto a = h.p.create_runtime().value();
    for (int round = 0; round < 32; ++round) {
        auto task = h.park(a);
        auto& slot = h.requests.ids[0];
        std::barrier go(3);
        Completion reply{}, stop{};
        std::jthread rpc([&, done = slot.done->retain()] { go.arrive_and_wait(); reply = done.resolve(40).value(); });
        std::jthread watchdog([&, done = slot.done->retain()] { go.arrive_and_wait(); stop = done.cancel().value(); });
        slot = {};
        go.arrive_and_wait();
        rpc.join();
        watchdog.join();
        drive(a, DriveStatus::Idle);
        if (reply == Completion::Accepted) {
            CHECK(stop == Completion::AlreadyCompleted && number(task.take_result(a)) == 41);
        } else {
            CHECK(stop == Completion::Accepted && reply == Completion::AlreadyCompleted);
            rejected(task.take_result(a), cancelled);
        }
    }
}

void retirement(Async& h, bool shutdown) {
    for (int round = 0; round < 32; ++round) {
        auto actor = std::make_optional(h.p.create_runtime().value());
        auto task = h.park(*actor);
        auto& slot = h.requests.ids[0];
        Completion reply{};
        std::barrier go(2);
        std::jthread rpc([&, done = slot.done->retain()] { go.arrive_and_wait(); reply = done.resolve(40).value(); });
        go.arrive_and_wait();
        if (shutdown) actor.reset();
        else {
            task.cancel(*actor).value();
            drive(*actor, DriveStatus::Idle);
            rejected(task.take_result(*actor), cancelled);
        }
        rpc.join();
        CHECK(reply == Completion::Accepted || (reply == Completion::Retired && slot.token->is_cancelled()));
        slot = {};
    }
}

void in_flight(Async& h) {
    auto actor = std::make_optional(h.p.create_runtime().value());
    auto task = h.park(*actor);
    std::binary_semaphore entered(0), release(0);
    auto lifetime = std::make_shared<int>(1);
    std::weak_ptr<int> weak = lifetime;
    actor->set_waker([&, pin = std::move(lifetime)] {
        entered.release();
        CHECK(release.try_acquire_for(10s) && *pin == 1);
    }).value();
    auto& slot = h.requests.ids[0];
    std::jthread rpc([done = slot.done->retain()] { CHECK(done.resolve(1).value() == Completion::Accepted); });
    slot = {};
    CHECK(entered.try_acquire_for(10s));
    actor.reset();
    CHECK(!weak.expired());
    release.release();
    rpc.join();
    CHECK(weak.expired());
}

struct Frame {
    struct promise_type {
        Frame get_return_object() { return {std::coroutine_handle<promise_type>::from_promise(*this)}; }
        std::suspend_never initial_suspend() noexcept { return {}; }
        std::suspend_always final_suspend() noexcept { return {}; }
        void return_void() noexcept {}
        void unhandled_exception() noexcept { CHECK(false); }
    };
    std::coroutine_handle<promise_type> handle;
    Frame(std::coroutine_handle<promise_type> h) : handle(h) {}
    Frame(const Frame&) = delete;
    ~Frame() { handle.destroy(); }
};

Frame observe(ActorExecutor& loop, Task task, int& value) {
    auto actor_thread = std::this_thread::get_id();
    auto result = co_await loop.await(std::move(task));
    CHECK(std::this_thread::get_id() == actor_thread);
    value = number(std::move(result));
}

void awaiter(Async& h) {
    auto a = h.p.create_runtime().value();
    ActorExecutor executor(a);
    int value = 0, abandoned = 0;
    auto frame = observe(executor, a.submit(h.fetch, {0}).value(), value);
    {
        auto discarded = observe(executor, a.submit(h.fetch, {1}).value(), abandoned);
        CHECK(!discarded.handle.done());
    }
    drive(executor, DriveStatus::Waiting);
    std::binary_semaphore event(0);
    a.set_waker([&] { event.release(); }).value();
    drive(executor, DriveStatus::Waiting);
    std::jthread rpc([done = h.requests.ids[0].done->retain()] {
        CHECK(done.resolve(41).value() == Completion::Accepted);
    });
    CHECK(event.try_acquire_for(10s));
    rpc.join();
    CHECK(!frame.handle.done() && value == 0);
    CHECK(h.requests.ids[1].done->resolve(4).value() == Completion::Accepted);
    drive(executor, DriveStatus::Idle);
    CHECK(frame.handle.done() && value == 42 && abandoned == 0);
    h.requests.ids = {};
}

void admitted_reload() {
    Requests requests;
    auto source = fixture("async");
    source.replace(source.find(".await + 1"), 10, ".await + 10 + current()");
    source += "\nfn current() -> i32 { 1 }\n";
    auto p = requests.program(source);
    auto a = p.create_runtime().value();
    auto fetch = p.bind("fetch", CallKind::Async).value();
    auto original = a.submit(fetch, {0}).value();
    source.replace(source.find("+ 10"), 4, "+ 30");
    source.replace(source.find("{ 1 }"), 5, "{ 2 }");
    p.reload_source(source).value();
    auto fresh = a.submit(fetch, {1}).value();
    drive(a, DriveStatus::Waiting);
    for (int i : {0, 1}) CHECK(requests.ids[i].done->resolve(0).value() == Completion::Accepted);
    drive(a, DriveStatus::Idle);
    CHECK(number(original.take_result(a)) == 12 && number(fresh.take_result(a)) == 32);
}

void async_suite() {
    Async h;
    test("one-shot wake, rearm, admission and partial readiness", [&] { notifications(h); });
    test("detached asynchronous strings and rejection", [&] { payloads(h); });
    test("task cancellation, abandonment and discarded observations", [&] { cancel_tasks(h); });
    test("concurrent resolve vs completer cancellation", [&] { compete(h); });
    test("completion vs task cancellation", [&] { retirement(h, false); });
    test("completion vs actor shutdown", [&] { retirement(h, true); });
    test("shutdown during an in-flight notification", [&] { in_flight(h); });
    test("actor-executor coroutine resumption", [&] { awaiter(h); });
    test("admitted body and current inner call after reload", admitted_reload);
}
