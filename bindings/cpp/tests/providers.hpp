// Included by main.cpp inside the test namespace.
Engine install(ModuleBuilder module) {
    EngineBuilder builder;
    builder.add_module(std::move(module)).value();
    return builder.build().value();
}

struct Overloaded {
    std::string operator()(std::string_view text) const { return std::string(text) + "!"; }
    std::string operator()(const std::string&) const { return "wrong overload"; }
};

template<class Register> void decoration(Register add) {
    ModuleBuilder module("game");
    add(module);
    auto engine = install(std::move(module));
    auto p = engine.load_bytes(artifact("provider.kbc")).value();
    auto rt = p.create_runtime().value();
    auto text = rt.call(p.bind("greet").value()).value().root();
    CHECK(text.string(rt).value() == "hello!");
}

void typed_providers() {
    decoration([](ModuleBuilder& m) {
        m.add_fn("decorate", [](std::string s) { return s + "!"; }).value();
        rejected(m.add_fn("decorate", [](std::string s) { return s; }), KAGARI_ERR_CONFIG);
    });
    decoration([](ModuleBuilder& m) {
        m.add_fn<std::string(std::string)>("decorate", [](auto s) { return s + "!"; }).value();
    });
    decoration([](ModuleBuilder& m) {
        m.add_fn<std::string(std::string_view)>("decorate", Overloaded{}).value();
    });
    decoration([](ModuleBuilder& m) {
        m.add_fn<std::string(std::string&)>("decorate", [](auto& s) { s += "!"; return s; }).value();
    });
    if (has(KAGARI_CAP_SOURCE)) {
        ModuleBuilder m("game");
        m.add_fn("increment", [](int32_t x) noexcept { return x + 1; }).value();
        int called = 0;
        m.add_fn("record", [&called](int32_t x) { called = x; }).value();
        auto source = fixture("v1");
        source.replace(source.find("    1"), 5, "    game::record(41);\n    game::increment(41)");
        auto p = install(std::move(m)).compile_source(source).value();
        auto rt = p.create_runtime().value();
        CHECK(number(rt.call(p.bind("version").value())) == 42 && called == 41);
    }
}

struct Tracked {
    int& drops;
    explicit Tracked(int& counter) : drops(counter) {}
    ~Tracked() { ++drops; }
};

void builder_ownership() {
    int drops = 0;
    auto provider = [&] {
        return [pin = std::make_unique<Tracked>(drops)](int32_t x) { return pin ? x : 0; };
    };
    {
        ModuleBuilder abandoned("game");
        abandoned.add_fn("echo", provider()).value();
        rejected(abandoned.add_fn("echo", provider()), KAGARI_ERR_CONFIG);
        CHECK(drops == 1);
    }
    CHECK(drops == 2);
    {
        ModuleBuilder m("game");
        m.add_fn("echo", provider()).value();
        m.add_async_fn("async_echo", [pin = std::make_unique<Tracked>(drops)](
                int32_t x, CancelToken, Completer<int32_t> done) {
            CHECK(pin);
            CHECK(done.resolve(x).value() == Completion::Accepted);
        }).value();
        EngineBuilder builder;
        builder.add_module(std::move(m)).value();
        CHECK(drops == 2);
    }
    CHECK(drops == 4);
}

void dynamic_providers() {
    int provider_drops = 0, actor_drops = 0, visits = 0;
    Runtime* saved = nullptr;
    Root retained;
    CancelToken stop;
    auto create = [&] {
        ModuleBuilder m("game");
        auto callback = [&, lifetime = std::make_unique<Tracked>(provider_drops)](
                            Context& ctx, std::span<const KagariVal> args) -> Result<KagariVal> {
            CHECK(lifetime && !provider_drops && !ctx.is_cancelled());
            CHECK(args.size() == 1 && ctx.string_copy(args[0]).value() == "hello");
            ctx.with_actor_data<Tracked>([&](Tracked& data) { CHECK(&data.drops == &actor_drops); }).value();
            rejected(ctx.with_actor_data<int>([](int&) {}), invalid);
            rejected(saved->string("nested"), state);
            retained = ctx.retain(args[0]).value(); // replace a live lease during execution
            auto reply = ctx.string("hello!").value();
            switch (++visits) {
            case 1: throw std::runtime_error("decoration failed");
            case 2: throw 7;
            case 3:
                CHECK(ctx.set_error("explicit failure") == KAGARI_OK);
                break;
            case 4:
                stop.trigger();
                CHECK(ctx.is_cancelled());
                break;
            case 5: rejected(ctx.string(std::string(16384, 'x')), KAGARI_ERR_RUNTIME_FAULT); break;
            }
            return reply;
        };
        m.add_fn("decorate", signature<std::string(std::string)>(), std::move(callback)).value();
        auto engine = install(std::move(m));
        return has(KAGARI_CAP_SOURCE) ? engine.compile_source(fixture("provider")).value()
                                      : engine.load_bytes(artifact("provider.kbc")).value();
    };
    {
        auto p = create();
        auto greet = p.bind("greet").value();
        CHECK(!provider_drops);
        auto actor = p.create_runtime(ActorData(std::make_unique<Tracked>(actor_drops)),
                                      Limits{limits.max_stack_bytes, 12 * 1024}).value();
        saved = &actor;
        CHECK(rejected(actor.call(greet), host_error).message.find("decoration failed") != std::string::npos);
        CHECK(retained.string(actor).value() == "hello");
        actor.set_actor_data(ActorData(std::make_unique<Tracked>(actor_drops))).value();
        CHECK(actor_drops == 1);
        rejected(actor.call(greet), host_error);
        CHECK(rejected(actor.call(greet), host_error).message.find("explicit failure") != std::string::npos);
        rejected(actor.call(greet, {}, &stop), cancelled);
        rejected(actor.call(greet), KAGARI_ERR_RUNTIME_FAULT);
        auto result = actor.call(greet).value();
        CHECK(result.root().string(actor).value() == "hello!" && visits == 6);
    }
    CHECK(retained.expired() && actor_drops == 2 && provider_drops == 1);
}

struct Player {
    int32_t hp;
    int& drops;
    int& discards;
    int commits = 0;
    const CancelToken* cancel = nullptr;

    Player(int32_t points, int& count, int& released) : hp(points), drops(count), discards(released) {}
    ~Player() { ++drops; }

    struct Change {
        int32_t amount;
        int& discards;
        ~Change() { ++discards; }
    };

    Change prepare(int32_t amount) const {
        if (amount < 0) throw std::invalid_argument("negative hp");
        if (cancel) cancel->trigger();
        return {amount, discards};
    }

    void commit(const Change& change) noexcept { hp = change.amount; ++commits; }
    void add(int32_t amount) { hp += amount; }
    int32_t read() const { return hp; }
    int32_t meter() const { return hp + 100; }
};

Engine host_engine() {
    ModuleBuilder m("game");
    auto hp = Field<Player>::writable<&Player::hp, &Player::prepare, &Player::commit>("hp");
    m.add_host_type<Player>("Actor", {hp}).value();
    rejected(m.add_host_type<Player>("Actor", {hp}), KAGARI_ERR_CONFIG);
    m.add_host_type<Player>("Meter", {Field<Player>::readonly<&Player::hp>("hp")}).value();
    m.add_method<Player, void(int32_t), &Player::add>("Actor", "add").value();
    m.add_method<const Player, int32_t(), &Player::read>("Actor", "read").value();
    m.add_method<const Player, int32_t(), &Player::meter>("Meter", "read").value();
    return install(std::move(m));
}

void host_objects() {
    int drops = 0, releases = 0;
    auto engine = host_engine();
    auto p = engine.compile_source(fixture("host")).value();
    auto other = engine.compile_source(fixture("host")).value().create_runtime().value();
    rejected(p.bind_host_type("game::Missing"), KAGARI_ERR_BIND);
    auto type = p.bind_host_type("game::Actor").value(), meter = p.bind_host_type("game::Meter").value();
    auto read_hp = p.bind<int32_t(HostRoot)>("read").value();
    auto update = p.bind<int32_t(HostRoot, int32_t)>("update").value();
    auto read_meter = p.bind("other").value();
    auto echo = p.bind<HostRoot(HostRoot)>("echo").value();
    auto scoped = p.bind("update", CallKind::Scoped).value(), escape = p.bind("echo", CallKind::Scoped).value();
    {
        auto a = p.create_runtime().value(), b = p.create_runtime().value();
        auto payload = std::make_unique<Player>(4, drops, releases);
        rejected(other.register_host(type, std::move(payload)), state);
        CHECK(payload && !drops);
        rejected(a.register_host(type, std::make_unique<int>(1)), invalid);
        auto reg = a.register_host(type, std::move(payload)).value();
        CHECK(!payload);
        rejected(b.root_host(reg), state);
        rejected(b.remove_host(reg), state);
        a.root_host(reg).value().drop(a).value();
        auto proxy = a.root_host(reg).value();
        rejected(b.call(read_hp, {proxy}), state);
        rejected(a.call(read_meter, {proxy}), invalid);
        CHECK(number(a.call(update, {proxy, 18})) == 20 && releases == 1);
        auto alias = a.call(echo, {proxy}).value().root();
        rejected(a.call(update, {proxy, -1}), host_error);
        CHECK(number(a.call(read_hp, {alias})) == 20 && releases == 1);
        int scoped_releases = 0;
        Player temp(7, drops, scoped_releases);
        rejected(a.call_scoped(scoped, meter, temp, {12}), invalid);
        rejected(a.call_scoped(update, type, temp, {12}), KAGARI_ERR_BIND);
        rejected(a.call_scoped(escape, type, temp), host_error);
        if (has(KAGARI_CAP_CANCELLATION)) {
            CancelToken stop;
            temp.cancel = &stop;
            rejected(a.call_scoped(scoped, type, temp, {12}, &stop), cancelled);
            CHECK(temp.hp == 7 && !temp.commits && scoped_releases == 1);
            temp.cancel = nullptr;
        }
        CHECK(number(a.call_scoped(scoped, type, temp, {12})) == 14);
        CHECK(temp.hp == 14 && temp.commits == 1 && !drops);
        a.remove_host(reg).value();
        CHECK(drops == 1);
        rejected(a.remove_host(reg), state);
        rejected(a.root_host(reg), state);
        rejected(a.call(read_hp, {proxy}), state);
        rejected(a.call(read_hp, {alias}), state);
        auto replacement = a.register_host(meter, std::make_unique<Player>(3, drops, releases)).value();
        CHECK(number(a.call(read_meter, {a.root_host(replacement).value()})) == 103);
    }
    CHECK(drops == 3); // removed, scoped stack lifetime, actor shutdown
}

void callbacks() {
    ModuleBuilder m("game");
    CallbackRoot retained;
    KagariVal borrowed{};
    bool failed = false;
    auto visit = [&](Context& ctx, std::span<const KagariVal> args) -> Result<KagariVal> {
        CHECK(args.size() == 2 && args[0].tag == KAGARI_VAL_CALLBACK);
        borrowed = args[0];
        if (retained.expired()) retained = ctx.retain_callback(borrowed).value();
        ctx.with_actor_data<int>([&](int& count) {
            ++count;
            rejected(ctx.call_callback(borrowed, {args[1]}), state);
        }).value();
        auto result = ctx.call_callback(borrowed, {args[1]});
        if (!result) {
            CHECK(result.error().kind == KAGARI_ERR_RUNTIME_FAULT);
            failed = true;
            return val(99); // cannot hide terminal stack exhaustion
        }
        ctx.with_actor_data<int>([](int& count) { CHECK(count > 0); }).value();
        return result;
    };
    auto sig = signature<int32_t(CallbackRoot, int32_t)>();
    Signature nested[]{signature<int32_t(int32_t)>()};
    rejected(m.add_fn("visit", sig, visit), invalid);
    m.add_fn("visit", sig, visit, nested).value();
    auto source = fixture("callback");
    auto p = install(std::move(m)).compile_source(source).value();
    auto a = p.create_runtime(ActorData(std::make_unique<int>(0)), Limits{65536, 65536}).value();
    auto b = p.create_runtime().value();
    auto run = p.bind("run").value();
    auto live = a.string("preserved").value(), alias = live.clone(a).value();
    CHECK(number(a.call(run, {2})) == 13 && !failed);
    CHECK(alias.string(a).value() == "preserved");
    rejected(a.call(run, {borrowed}), state);
    rejected(b.call_callback(retained, {2}), state);
    auto copy = retained.clone(a).value();
    CHECK(number(a.call_callback(copy, {2})) == 13);
    source[source.find("    1") + 4] = '2';
    source[source.find("10 + version()")] = '3';
    p.reload_source(source).value();
    CHECK(number(a.call_callback(retained, {2})) == 14);
    CHECK(number(a.call(run, {2})) == 34);
    rejected(a.call(run, {1000000}), KAGARI_ERR_RUNTIME_FAULT);
    CHECK(failed && live.string(a).value() == "preserved");
    retained.drop(a).value();
    rejected(a.call_callback(retained, {2}), state);
}

void arrays() {
    auto p = EngineBuilder{}.build().value().compile_source(fixture("array")).value();
    auto a = p.create_runtime().value(), b = p.create_runtime().value();
    auto width = [&]<class T>(const char* name, T first, T last) {
        auto root = a.call(p.bind<ArrayRoot()>(name).value()).value().root();
        int visits = 0;
        root.with_slice<T>(a, [&](std::span<T> data) {
            CHECK(data.size() == 2 && data[0] == first && data[1] == last);
            data[1] = first;
            ++visits;
        }).value();
        root.with_slice<const T>(a, [&](std::span<const T> data) {
            CHECK(data[1] == first);
            ++visits;
        }).value();
        CHECK(visits == 2);
    };
    width("signed8", int8_t{-1}, int8_t{2});
    width("signed16", int16_t{-1}, int16_t{2});
    width("signed32", int32_t{-1}, int32_t{2});
    width("signed64", int64_t{-1}, int64_t{2});
    width("unsigned8", uint8_t{1}, uint8_t{2});
    width("unsigned16", uint16_t{1}, uint16_t{2});
    width("unsigned32", uint32_t{1}, uint32_t{2});
    width("unsigned64", uint64_t{1}, uint64_t{2});
    width("float32", 1.5f, 2.5f);
    width("float64", 1.5, 2.5);
    auto empty = p.bind("empty_array").value(), update = p.bind("update").value();
    for (bool is_empty : {false, true}) {
        auto root = is_empty ? a.call(empty).value().root() : a.run_entry().value().value.root();
        auto alias = root.clone(a).value();
        auto never = [](auto) -> KagariStatus { throw std::logic_error("unexpected array visit"); };
        rejected(root.with_slice<float>(a, never), invalid);
        rejected(root.with_slice<int32_t>(b, never), state);
        rejected(root.with_slice<int32_t>(a, [&](std::span<int32_t> view) -> KagariStatus {
            CHECK(view.empty() == is_empty);
            rejected(alias.with_slice<const int32_t>(a, never), state);
            rejected(alias.drop(a), state);
            rejected(a.call(empty), state);
            if (!view.empty()) view[1] = 41;
            throw 1;
        }), host_error);
        if (!is_empty) CHECK(number(a.call(update, {root, alias})) == 42);
    }
}
