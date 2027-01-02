// Run from the repository root with the FFI01 artifacts already produced.
#include <kagari.hpp>
#include <array>
#include <atomic>
#include <barrier>
#include <bit>
#include <chrono>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <iterator>
#include <semaphore>
#include <thread>

namespace {
using namespace kagari;
using namespace std::string_literals;
using namespace std::chrono_literals;

template<class... T> constexpr bool owners = ((!std::copyable<T> && !std::copy_constructible<T> && std::movable<T>) && ...);
static_assert(owners<Engine, EngineBuilder, ModuleBuilder, SharedProgram, PreparedUpdate, Runtime, Func,
                     HostType, RegisteredHost, Root, CallbackRoot, CancelToken, Task, Completer<int32_t>, Value>);

[[noreturn]] void failure(const char* expression, int line, const char* file) {
    std::cerr << file << ':' << line << ": failed: " << expression << '\n';
    std::exit(EXIT_FAILURE);
}

#define CHECK(expr) do { if (!(expr)) failure(#expr, __LINE__, __FILE__); } while (false)

template<class T> Error rejected(Result<T> result, KagariStatus expected) {
    if (result || result.error().kind != expected || result.error().message.empty()) {
        std::cerr << "Expected status " << expected << ", got ";
        if (result) std::cerr << "success\n";
        else std::cerr << result.error().kind << ": " << result.error().message << '\n';
        std::exit(EXIT_FAILURE);
    }
    return std::move(result).error();
}

int passed = 0;

template<class F> void test(const char* name, F body) {
    std::cout << "[test] " << name << std::endl;
    body();
    ++passed;
}

const std::string fixtures = "crates/kagari-capi/tests/fixtures/";
const std::string artifacts = "target/ffi01/";
constexpr Limits limits{8 * 1024 * 1024, 64 * 1024 * 1024};
constexpr auto state = KAGARI_ERR_INVALID_STATE;
constexpr auto invalid = KAGARI_ERR_INVALID_ARGUMENT;
constexpr auto unsupported = KAGARI_ERR_UNSUPPORTED;
constexpr auto cancelled = KAGARI_ERR_CANCELLED;
constexpr auto host_error = KAGARI_ERR_HOST_CALLBACK;
constexpr auto conflict = KAGARI_ERR_RELOAD_CONFLICT;

std::string read(const std::string& path) {
    std::ifstream in(path, std::ios::binary);
    if (!in) throw std::runtime_error("Cannot open " + path);
    std::string data(std::istreambuf_iterator<char>(in), {});
    CHECK(!data.empty());
    return data;
}

std::string artifact(const char* name) { return read(artifacts + name); }
std::string fixture(const char* name) { return read(fixtures + name + ".kgr"); }
bool has(uint32_t cap) { return (capabilities() & cap) != 0; }

int32_t number(Result<Value> result) { return result.value().as<int32_t>().value(); }

Engine configured() {
    EngineBuilder b;
    b.set_jit(JitMode::Off).value();
    b.set_limits(limits).value();
    b.require_patch_support().value();
    return b.build().value();
}

void packages() {
    CHECK(abi_version() == KAGARI_CAPI_ABI_VERSION);
    EngineBuilder b;
    rejected(b.set_jit(static_cast<JitMode>(UINT32_MAX)), invalid);
    rejected(b.enable_std(static_cast<Std>(UINT32_MAX)), invalid);
    for (auto mode : {JitMode::Tiered, JitMode::Eager}) {
        auto setting = b.set_jit(mode);
        if (has(KAGARI_CAP_JIT)) setting.value();
        else rejected(std::move(setting), unsupported);
    }
    if (has(KAGARI_CAP_STDLIB)) {
        b.enable_std(Std::Math | Std::Collections).value();
        b.enable_std(Std::All).value();
    } else rejected(b.enable_std(Std::All), unsupported);
    auto engine = b.build().value().clone();
    rejected(engine.load_bytes(Bytes(KagariSlice{nullptr, 0})), KAGARI_ERR_VERIFY);
    rejected(engine.load_bytes(Bytes(KagariSlice{nullptr, 1})), invalid);
    auto app = engine.load_bytes(artifact("graph.kapp")).value();
    auto base = artifact("graph-0.kbc");
    rejected(engine.load_package(base, {}), KAGARI_ERR_VERIFY);
    auto one = artifact("graph-1.kbc"), two = artifact("graph-2.kbc"), three = artifact("graph-3.kbc");
    std::array<Bytes, 3> deps{three, two, one};
    auto program = engine.load_package(base, deps).value();
    auto a = app.create_runtime().value();
    auto b2 = program.create_runtime({}, limits, true).value();
    auto score = program.bind<int32_t()>("score").value();
    CHECK(a.run_entry().value().value.as<int32_t>().value() == 42);
    CHECK(b2.run_entry().value().value.as<int32_t>().value() == 42);
    rejected(a.call(score), state);
    CHECK(number(b2.call(score)) == 42);
}

void entries(const Engine& engine) {
    auto actor = engine.load_bytes(artifact("entry.kbc")).value().create_runtime().value();
    auto ok = actor.run_entry().value();
    CHECK(!ok.script_error && ok.value.as<int32_t>().value() == 42);
    auto err = actor.run_entry().value();
    CHECK(err.script_error && err.value.tag() == KAGARI_VAL_ROOT);
    auto trap = rejected(actor.run_entry(), KAGARI_ERR_RUNTIME_FAULT);
    CHECK(trap.backtrace.empty());
    CHECK(err.value.root().string(actor).value() == "rejected");
    CHECK(actor.run_entry().value().value.as<int32_t>().value() == 1);
}

void updates(const Engine& engine, bool source) {
    auto program = source ? engine.compile_source(fixture("v1")).value() : engine.load_bytes(artifact("v2.kbc")).value();
    auto alias = program.clone();
    auto other = engine.load_bytes(artifact("v2.kbc")).value();
    auto a = program.create_runtime().value(), fixed = program.create_runtime({}, limits, true).value();
    auto version = program.bind<int32_t()>("version").value(), saved = program.bind<int32_t()>("saved").value();
    CHECK(number(a.call(version)) == (source ? 1 : 2));
    CHECK(number(a.call(saved)) == (source ? 11 : 22));
    if (source) {
        rejected(alias.reload_source("pub fn ("), KAGARI_ERR_COMPILE);
        CHECK(number(a.call(version)) == 1);
        alias.reload_source(fixture("v2")).value();
        CHECK(number(a.call(saved)) == 12);
    }
    CHECK(number(a.call(version)) == 2);
    auto digest = artifact(source ? "reloaded.predecessor" : "loaded.predecessor");
    CHECK(digest.size() == 32 && program.patch_predecessor().value() == digest);
    auto patch = artifact(source ? "reloaded.patch" : "loaded.patch");
    ModuleIdentity owners[]{{artifact("owner"), {}}};
    ModuleIdentity wrong[]{{"wrong::package", {}}};
    rejected(program.prepare_patch(patch, wrong), conflict);
    wrong[0] = {owners[0].package_id, {"wrong"}};
    rejected(program.prepare_patch(patch, wrong), conflict);
    wrong[0].segments.assign(65, "a");
    rejected(program.prepare_patch(patch, wrong), invalid);
    wrong[0].segments.assign(2, std::string(32768, 'x'));
    rejected(program.prepare_patch(patch, wrong), invalid);
    rejected(program.prepare_patch(patch, {}), conflict);
    rejected(program.prepare_patch(artifact("v2.kbc"), owners), conflict);
    auto prepare = [&] { return program.prepare_patch(patch, owners).value(); };
    prepare(); // abandoned draft
    rejected(other.publish(prepare()), conflict);
    CancelToken stop;
    stop.trigger();
    rejected(program.prepare_patch(patch, owners, &stop), cancelled);
    rejected(alias.publish(prepare(), &stop), cancelled);
    CHECK(number(a.call(version)) == 2 && program.patch_predecessor().value() == digest);
    auto stale = prepare(), winner = prepare();
    patch.clear();
    alias.publish(std::move(winner)).value();
    rejected(program.publish(std::move(stale)), conflict);
    auto after = alias.patch_predecessor().value();
    CHECK(after && after->size() == 32 && *after != digest);
    CHECK(number(a.call(version)) == 3 && number(a.call(saved)) == (source ? 13 : 23));
    CHECK(number(fixed.call(version)) == (source ? 1 : 2));
    rejected(program.reload_source(fixture("v2")), has(KAGARI_CAP_SOURCE) ? state : unsupported);
}

void sources(const Engine& engine) {
    auto dir = "target/bindings/.kagari-host"s;
    std::filesystem::create_directories(dir);
    auto path = fixtures + "v1.kgr";
    if (!has(KAGARI_CAP_SOURCE)) {
        rejected(engine.export_declarations(dir + "/declarations"), unsupported);
        rejected(engine.compile_file(path), unsupported);
        rejected(engine.compile_source(fixture("v1")), unsupported);
        return;
    }
    engine.export_declarations(dir + "/declarations").value();
    CHECK(!read(dir + "/std-profile.toml").empty());
    rejected(engine.compile_source("pub fn ("), KAGARI_ERR_COMPILE);
    auto p = engine.compile_file(path).value();
    auto rt = p.create_runtime().value();
    CHECK(number(rt.call(p.bind("version").value())) == 1);
}

void binding(const SharedProgram& p) {
    auto rt = p.create_runtime().value();
    CHECK(!p.try_bind("absent").value());
    rejected(p.bind("absent"), KAGARI_ERR_BIND);
    rejected(p.try_bind<int32_t(bool)>("echo_i32"), KAGARI_ERR_BIND);
    rejected(p.try_bind("echo_i32", CallKind::Async), KAGARI_ERR_BIND);
    rejected(p.bind<uint32_t(int32_t)>("echo_i32"), KAGARI_ERR_BIND);
    auto fn = p.try_bind<int32_t(int32_t)>("echo_i32").value();
    CHECK(fn && fn->param_count() == 1 && fn->param_type(1) == UINT32_MAX);
    CHECK(fn->return_type() == KAGARI_VAL_I32 && fn->param_type(0) == KAGARI_VAL_I32);
    CHECK(number(rt.call(*fn, {9})) == 9);
    auto bad = val(1);
    bad.tag = UINT32_MAX;
    rejected(rt.call(*fn, {bad}), invalid);
    bad = val(1);
    bad.reserved = 1;
    rejected(rt.call(*fn, {bad}), invalid);
    bad = val(int8_t{1});
    bad.as.i64 = 128;
    rejected(rt.call(p.bind("echo_i8").value(), {bad}), invalid);
    bad = val(true);
    bad.as.u64 = 2;
    rejected(rt.call(p.bind("echo_bool").value(), {bad}), invalid);
    rejected(rt.call(p.bind("echo_char").value(), {char32_t{0xd800}}), invalid);
}

void scalars(const SharedProgram& p) {
    auto rt = p.create_runtime().value();
    auto echo = [&]<class T>(const char* name, T x) {
        auto f = p.bind<T(T)>(name).value();
        auto result = rt.call(f, {x}).value();
        CHECK(result.tag() == type_code<T> && result.template as<T>().value() == x);
        if constexpr (std::floating_point<T>) {
            using Bits = std::array<unsigned char, sizeof(T)>;
            CHECK(std::bit_cast<Bits>(result.template as<T>().value()) == std::bit_cast<Bits>(x));
        }
    };
    echo("echo_unit", Unit{});
    echo("echo_bool", false);
    echo("echo_bool", true);
    echo("echo_char", char32_t{0x10ffff});
    echo("echo_i8", int8_t{INT8_MIN});
    echo("echo_i16", int16_t{INT16_MIN});
    echo("echo_i32", int32_t{INT32_MIN});
    echo("echo_i64", int64_t{INT64_MIN});
    echo("echo_u8", uint8_t{UINT8_MAX});
    echo("echo_u16", uint16_t{UINT16_MAX});
    echo("echo_u32", uint32_t{UINT32_MAX});
    echo("echo_u64", uint64_t{UINT64_MAX});
    echo("echo_f32", -13.25f);
    echo("echo_f32", -0.0f);
    echo("echo_f64", 1.0000000000000002);
    echo("echo_f64", -0.0);
}

void roots(const SharedProgram& p) {
    auto a = p.create_runtime().value(), b = p.create_runtime().value();
    auto make = p.bind<StructRoot()>("player").value();
    auto f = p.bind<int32_t(StructRoot, StructRoot)>("f").value();
    auto x = a.call(make).value().root(), y = b.call(make).value().root();
    auto moved = std::move(a);
    rejected(x.clone(a), state);
    rejected(x.drop(a), state);
    rejected(a.call(make), state);
    a = std::move(moved);
    auto first = x.borrow().as.root, second = y.borrow().as.root;
    CHECK(first.actor_id != second.actor_id && first.slot == second.slot && first.generation == second.generation);
    rejected(b.call(f, {x, x}), state);
    rejected(x.clone(b), state);
    rejected(x.drop(b), state);
    rejected(x.string(a), invalid);
    CHECK(number(a.call(f, {x, x})) == 41);
    auto copy = x.clone(a).value();
    CHECK(number(a.call(f, {x, copy})) == 42);
    Args stale{x, copy};
    x.drop(a).value();
    rejected(x.drop(a), state);
    auto newer = a.call(make).value();
    CHECK(newer.borrow().as.root.slot == first.slot && newer.borrow().as.root.generation > first.generation);
    rejected(a.call(f, stale), state);
    CHECK(number(a.call(f, {copy, copy})) == 43);
    rejected(a.call(f, {copy, a.call(p.bind("team").value()).value()}), invalid);
    b = p.create_runtime().value();
    CHECK(y.expired());
    rejected(y.clone(b), state);
}

void fields(const SharedProgram& p) {
    auto a = p.create_runtime().value(), b = p.create_runtime().value();
    auto profile = a.call(p.bind("profile").value()).value().root();
    CHECK(number(profile.field(a, "rank")) == 7);
    CHECK(profile.field(a, "empty").value().as<Unit>());
    auto owner = profile.field(a, "owner").value().root();
    auto name = profile.field(a, "name").value().root();
    rejected(profile.field(b, "rank"), state);
    rejected(profile.field(a, "private_id"), KAGARI_ERR_BIND);
    rejected(profile.field(a, "history"), unsupported);
    profile.drop(a).value();
    CHECK(name.string(a).value() == "Kagari" && number(owner.field(a, "score")) == 40);
}

void strings(const SharedProgram& p) {
    auto rt = p.create_runtime().value();
    auto echo = p.bind<std::string(std::string)>("echo_string").value();
    rejected(rt.string("\xff"), invalid);
    CHECK(rt.string({}).value().string(rt).value().empty());
    auto text = "a\0\xe7\x8c\xab"s;
    auto original = rt.string(text).value();
    auto copy = rt.call(echo, {original}).value().root();
    original.drop(rt).value();
    CHECK(copy.string(rt).value() == text);
    auto tight = p.create_runtime({}, Limits{limits.max_stack_bytes, 12 * 1024}).value();
    auto large = std::string(8192, 'x');
    auto live = tight.string(large).value();
    rejected(tight.string(large), KAGARI_ERR_RUNTIME_FAULT);
    CHECK(live.string(tight).value() == large);
}

void cancellation(const SharedProgram& p) {
    auto a = p.create_runtime().value();
    auto spin = p.bind("spin").value();
    auto started = p.bind("started").value();
    CancelToken c;
    CHECK(!c.is_cancelled());
    std::jthread thread([copy = c.clone()] { std::this_thread::sleep_for(50ms); copy.trigger(); });
    if (has(KAGARI_CAP_CANCELLATION)) rejected(a.call(spin, {100000000}, &c), cancelled);
    thread.join();
    CHECK(c.is_cancelled());
    rejected(a.call(spin, {3}, &c), cancelled);
    CHECK(a.call(started).value().as<bool>().value() == has(KAGARI_CAP_CANCELLATION));
    CHECK(number(a.call(spin, {3})) == 3);
}

#include "providers.hpp"
#include "tasks.hpp"

void suite() {
    test("ABI, feature configuration and packages", packages);
    auto engine = configured();
    test("entry success, script Err and trap", [&] { entries(engine); });
    test("source capabilities, file and declaration export", [&] { sources(engine); });
    test("binary patch and installation isolation", [&] { updates(engine, false); });
    if (has(KAGARI_CAP_SOURCE)) test("source reload then patch", [&] { updates(engine, true); });
    auto p = engine.load_bytes(artifact("values.kbc")).value();
    test("dynamic, optional and checked binding", [&] { binding(p); });
    test("scalar widths, Unit, Bool and Char", [&] { scalars(p); });
    test("repeated, stale and foreign roots", [&] { roots(p); });
    test("public struct fields and nested ownership", [&] { fields(p); });
    test("strings and heap limits", [&] { strings(p); });
    test("cancellation and recovery", [&] { cancellation(p); });
    test("unbuilt modules, builders and rejected provider ownership", builder_ownership);
    test("deduced and explicit providers", typed_providers);
    test("actor data, provider lifetime and sticky failures", dynamic_providers);
    if (has(KAGARI_CAP_SOURCE)) {
        test("durable and scoped Host objects", host_objects);
        test("retained callbacks, GC, reentry and sticky exhaustion", callbacks);
        test("numeric array visitors and exclusive loans", arrays);
        async_suite();
    }
}
} // namespace

int main() {
    try {
        suite();
        std::cout << passed << " tests passed (capabilities 0x" << std::hex << kagari::capabilities() << ")\n";
        return EXIT_SUCCESS;
    } catch (const std::exception& e) { std::cerr << e.what() << '\n'; }
    catch (...) { std::cerr << "Unexpected exception\n"; }
    return EXIT_FAILURE;
}
