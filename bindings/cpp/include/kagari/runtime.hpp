#pragma once

#include "base.hpp"
#include <typeinfo>

namespace kagari {

class Runtime;
class Context;
class SharedProgram;
class Task;
using Limits = KagariRuntimeLimits;

enum class CallKind : uint32_t { Sync = KAGARI_CALL_SYNC, Scoped = KAGARI_CALL_SCOPED, Async = KAGARI_CALL_ASYNC };
enum class DriveStatus : uint32_t { Idle = KAGARI_DRIVE_IDLE, Runnable = KAGARI_DRIVE_RUNNABLE, Waiting = KAGARI_DRIVE_WAITING };

class Func {
    detail::Owner<KagariFunc, kagari_func_free> fn_;
    explicit Func(KagariFunc* fn) : fn_(fn) {}
    friend class SharedProgram;
    friend class Runtime;

public:
    size_t param_count() const noexcept { return kagari_func_param_count(fn_.get()); }
    uint32_t param_type(size_t i) const noexcept { return kagari_func_param_type(fn_.get(), i); }
    uint32_t return_type() const noexcept { return kagari_func_return_type(fn_.get()); }
};

class HostType {
    detail::Owner<KagariHostTypeId, kagari_host_type_id_free> id_;
    const std::type_info* payload_;
    HostType(KagariHostTypeId* id, const std::type_info& type) : id_(id), payload_(&type) {}
    friend class SharedProgram;
    friend class Runtime;
};

// Freeing a registration token is not revocation. Use Runtime::remove_host for that.
class RegisteredHost {
    detail::Owner<KagariRegisteredHost, kagari_registered_host_free> registration_;
    explicit RegisteredHost(KagariRegisteredHost* r) : registration_(r) {}
    friend class Runtime;
};

namespace detail {
struct Actor;

// Destruction in a callback (including actor-data replacement) cannot reenter
// the C runtime. The lease itself supplies a node, so deferring never allocates.
struct Lease {
    std::weak_ptr<Actor> actor;
    KagariVal value{};
    KagariTask* task = nullptr;
    Lease* next = nullptr;

    explicit Lease(const std::shared_ptr<Actor>& owner) : actor(owner) {}
};

struct Retire { void operator()(Lease* lease) const noexcept; };
using Ticket = std::unique_ptr<Lease, Retire>;

struct Actor {
    KagariRuntime* rt = nullptr;
    Lease* deferred = nullptr;
    bool active = false, poisoned = false;

    ~Actor() { if (rt) kagari_runtime_free(rt); }

    void release(Lease* lease) noexcept {
        if (!poisoned) {
            if (lease->task) kagari_task_free(rt, lease->task);
            else if (lease->value.tag) poisoned = kagari_root_drop(rt, lease->value.as.root) == KAGARI_ERR_PANIC;
        }
        delete lease;
    }

    struct Guard {
        std::shared_ptr<Actor> pin;
        ~Guard() {
            while (pin->deferred) pin->release(std::exchange(pin->deferred, pin->deferred->next));
            pin->active = false;
        }
    };
};

inline void Retire::operator()(Lease* lease) const noexcept {
    if (auto a = lease->actor.lock()) {
        if (a->active) lease->next = std::exchange(a->deferred, lease);
        else a->release(lease);
    } else delete lease; // Runtime shutdown already reclaimed the C entry.
}

inline KagariVal handle(KagariRoot root, uint32_t tag = KAGARI_VAL_ROOT) noexcept {
    KagariVal v{};
    v.tag = tag;
    v.as.root = root;
    return v;
}
} // namespace detail

// Exclusive actor-owned state. Its destructor must be legal on any actor thread.
class ActorData {
    std::unique_ptr<void, KagariDropFn> data_{nullptr, nullptr};
    const std::type_info* type_ = &typeid(void);
    friend class Context;

public:
    ActorData() = default;

    template<class T> explicit ActorData(std::unique_ptr<T> data)
        : data_(data.release(), detail::destroy<T>), type_(&typeid(T)) {}
};

namespace detail {
struct Slot {
    std::weak_ptr<Actor> actor;
    ActorData data;
    bool borrowed = false;
};
} // namespace detail

class Value;

// Actor-local, including destruction. A root never prolongs the actor lifetime.
class Root {
    detail::Ticket lease_;
    explicit Root(detail::Ticket lease) : lease_(std::move(lease)) {}
    friend class Context;
    friend class Runtime;
    friend class Value;

public:
    Root() = default;
    bool expired() const noexcept { return !lease_ || lease_->actor.expired(); }
    KagariVal borrow() const noexcept { return lease_ ? lease_->value : detail::handle({}); }
    Result<void> drop(Runtime& runtime);
    Result<Root> clone(Runtime& runtime) const;
    Result<std::string> string(Runtime& runtime) const;
    Result<Value> field(Runtime& runtime, std::string_view name) const;

    // T is mutable; use const T for a read loan. Never retain the span.
    template<class T, class F> Result<void> with_slice(Runtime& runtime, F&& visitor) const;
};

class CallbackRoot {
    Root root_;
    explicit CallbackRoot(Root root) : root_(std::move(root)) {}
    friend class Context;
    friend class Runtime;
    friend class Value;

public:
    CallbackRoot() = default;
    bool expired() const noexcept { return root_.expired(); }
    KagariVal borrow() const noexcept { return root_.borrow(); }
    Result<void> drop(Runtime& r) { return root_.drop(r); }

    Result<CallbackRoot> clone(Runtime& r) const {
        auto copy = root_.clone(r);
        if (!copy) return Unexpected{std::move(copy).error()};
        return CallbackRoot(std::move(*copy));
    }
};

class Value {
    KagariVal scalar_{};
    Root root_;
    friend class Runtime;

public:
    uint32_t tag() const noexcept { return borrow().tag; }
    KagariVal borrow() const noexcept { return root_.lease_ ? root_.borrow() : scalar_; }
    template<Scalar T> Result<T> as() const { return scalar<T>(borrow()); }

    Root& root() & {
        if (!root_.lease_) throw std::logic_error("Expected rooted value");
        return root_;
    }

    Root root() && { return std::move(this->root()); }

    Result<CallbackRoot> callback() && {
        if (tag() != KAGARI_VAL_CALLBACK) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Expected callback");
        return CallbackRoot(std::move(root_));
    }
};

struct Entry { Value value; bool script_error; };

// A borrowed argument is an ID, not a second lease. Keeping it after the
// original drops is safe: the actor checks the generation on every use.
struct Arg {
    KagariVal value;
    template<Scalar T> Arg(T x) : value(val(x)) {}
    Arg(const Root& x) : value(x.borrow()) {}
    Arg(const CallbackRoot& x) : value(x.borrow()) {}
    Arg(const Value& x) : value(x.borrow()) {}
    Arg(KagariVal x) : value(x) {}
};

class Args {
    std::vector<KagariVal> values_;

public:
    Args(std::initializer_list<Arg> args) {
        values_.reserve(args.size());
        for (auto& a : args) values_.push_back(a.value);
    }

    explicit Args(std::span<const KagariVal> args) : values_(args.begin(), args.end()) {}
    const KagariVal* data() const noexcept { return values_.data(); }
    size_t size() const noexcept { return values_.size(); }
};

// All operations on a Runtime and its actor-local leases must be serialized.
class Runtime {
    std::shared_ptr<detail::Actor> actor_;
    explicit Runtime(std::shared_ptr<detail::Actor> actor) : actor_(std::move(actor)) {}
    friend class SharedProgram;
    friend class Root;
    friend class Task;

    template<class F, class... A> Result<void> run(F fn, A... args) {
        if (!actor_ || actor_->active) return detail::fail(KAGARI_ERR_INVALID_STATE, "Missing or active actor");
        if (actor_->poisoned) return detail::fail(KAGARI_ERR_PANIC, "Actor poisoned");
        detail::Actor::Guard guard{actor_};
        guard.pin->active = true;
        auto status = detail::check(fn, guard.pin->rt, args...);
        if (!status && status.error().kind == KAGARI_ERR_PANIC) guard.pin->poisoned = true;
        return status;
    }

    template<class F, class... A> Result<Value> invoke(F fn, A... args) {
        auto actor = actor_;
        KagariVal out{};
        auto status = run(fn, args..., &out);
        if (!status) return Unexpected{std::move(status).error()};
        return adopt(actor, out);
    }

    static Value adopt(const std::shared_ptr<detail::Actor>& actor, KagariVal out) {
        Value v;
        if (out.tag <= KAGARI_VAL_CHAR) v.scalar_ = out;
        else {
            try { v.root_.lease_.reset(new detail::Lease(actor)); }
            catch (...) { kagari_root_drop(actor->rt, out.as.root); throw; }
            v.root_.lease_->value = out;
        }
        return v;
    }

    template<class F, class... A> Result<Root> make_root(uint32_t tag, F fn, A... args) {
        auto lease = std::make_unique<detail::Lease>(actor_);
        KagariRoot out{};
        auto status = run(fn, args..., &out);
        if (!status) return Unexpected{std::move(status).error()};
        lease->value = detail::handle(out, tag);
        return Root(detail::Ticket(lease.release()));
    }

public:
    Runtime(Runtime&&) noexcept = default;
    Runtime& operator=(Runtime&&) noexcept = default;
    ~Runtime() { actor_.reset(); } // Mark empty before invoking any actor-owned destructors.

    Result<void> set_actor_data(ActorData data) {
        auto slot = std::make_unique<detail::Slot>(detail::Slot{actor_, std::move(data)});
        auto result = run(kagari_runtime_set_actor_data, slot.get(), detail::destroy<detail::Slot>);
        if (result) slot.release();
        return result;
    }

    Result<Root> string(std::string_view text) {
        return make_root(KAGARI_VAL_ROOT, kagari_string_new, detail::slice(text));
    }

    Result<Entry> run_entry(const CancelToken* cancel = nullptr) {
        auto actor = actor_;
        KagariVal out{};
        bool failed = false;
        auto status = run(kagari_runtime_run_entry, detail::token(cancel), &out, &failed);
        if (!status) return Unexpected{std::move(status).error()};
        return Entry{adopt(actor, out), failed};
    }

    Result<Value> call(const Func& fn, const Args& args = {}, const CancelToken* cancel = nullptr) {
        return invoke(kagari_runtime_call, fn.fn_.get(), args.data(), args.size(), detail::token(cancel));
    }

    Result<Value> call_callback(const CallbackRoot& cb, const Args& args = {}, const CancelToken* cancel = nullptr) {
        return invoke(kagari_runtime_call_callback, cb.borrow().as.root, args.data(), args.size(), detail::token(cancel));
    }

    // On failure the caller still owns payload. A successful registration
    // transfers exclusive ownership, including destruction at actor shutdown.
    template<class T> Result<RegisteredHost> register_host(const HostType& type, std::unique_ptr<T>&& payload) {
        if (*type.payload_ != typeid(T)) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Wrong host payload");
        KagariRegisteredHost* out = nullptr;
        auto status = run(kagari_runtime_register_host, type.id_.get(), payload.get(), detail::destroy<T>, &out);
        if (!status) return Unexpected{std::move(status).error()};
        payload.release();
        return RegisteredHost(out);
    }

    Result<Root> root_host(const RegisteredHost& host) {
        return make_root(KAGARI_VAL_HOST_OBJ, kagari_runtime_root_host, host.registration_.get());
    }

    Result<void> remove_host(const RegisteredHost& host) {
        return run(kagari_runtime_remove_host, host.registration_.get());
    }

    // Lend an unregistered payload exclusively for this activation only.
    template<class T> Result<Value> call_scoped(const Func& fn, const HostType& type, T& payload,
                                                const Args& args = {}, const CancelToken* cancel = nullptr) {
        if (*type.payload_ != typeid(T)) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Wrong host payload");
        return invoke(kagari_runtime_call_scoped, fn.fn_.get(), type.id_.get(), std::addressof(payload),
                      args.data(), args.size(), detail::token(cancel));
    }

    Result<Task> submit(const Func& fn, const Args& args = {}, const CancelToken* admission = nullptr);

    Result<DriveStatus> drive_ready() {
        KagariDriveStatus out{};
        auto status = run(kagari_runtime_drive_ready, &out);
        if (!status) return Unexpected{std::move(status).error()};
        return static_cast<DriveStatus>(out);
    }

    // One shot; may run immediately or on a worker. Only signal the actor loop.
    template<class F> Result<void> set_waker(F wake) {
        auto data = std::make_unique<F>(std::move(wake));
        auto thunk = +[](void* p) noexcept {
            try { std::invoke(*static_cast<F*>(p)); } catch (...) { /* Notification has no error channel. */ }
        };
        auto status = run(kagari_runtime_set_waker, thunk, data.get(), detail::destroy<F>);
        if (status) data.release();
        return status;
    }
};

inline Result<void> Root::drop(Runtime& r) {
    if (!lease_ || !r.actor_ || lease_->actor.lock() != r.actor_ || r.actor_->active)
        return detail::fail(KAGARI_ERR_INVALID_STATE, "Expired, busy or foreign root");
    auto& a = *r.actor_;
    if (a.poisoned) return detail::fail(KAGARI_ERR_PANIC, "Actor poisoned");
    auto status = kagari_root_drop(a.rt, borrow().as.root);
    if (status == KAGARI_ERR_PANIC) a.poisoned = true;
    if (status != KAGARI_OK) return detail::fail(status, "Root drop failed");
    delete lease_.release();
    return {};
}

inline Result<Root> Root::clone(Runtime& r) const {
    auto v = borrow();
    return r.make_root(v.tag, kagari_root_clone, v.as.root);
}

inline Result<std::string> Root::string(Runtime& r) const {
    KagariBytes* out = nullptr;
    auto status = r.run(kagari_string_copy, borrow().as.root, &out);
    if (!status) return Unexpected{std::move(status).error()};
    return detail::take_bytes(out);
}

inline Result<Value> Root::field(Runtime& r, std::string_view name) const {
    return r.invoke(kagari_struct_get_field, borrow().as.root, detail::slice(name));
}

template<class T, class F> Result<void> Root::with_slice(Runtime& r, F&& visitor) const {
    static_assert(type_code<T> >= KAGARI_VAL_I8 && type_code<T> <= KAGARI_VAL_F64 && !std::is_volatile_v<T>);
    auto invoke = [&]([[maybe_unused]] const void* read, [[maybe_unused]] void* write, size_t n) {
        T* ptr;
        if constexpr (std::is_const_v<T>) ptr = static_cast<T*>(read);
        else ptr = static_cast<T*>(write);
        auto view = n ? std::span<T>(ptr, n) : std::span<T>{};
        if constexpr (std::is_void_v<std::invoke_result_t<F&, std::span<T>>>) {
            std::invoke(visitor, view);
            return KagariStatus{KAGARI_OK};
        } else return static_cast<KagariStatus>(std::invoke(visitor, view));
    };
    auto thunk = +[](void* data, const void* read, void* write, size_t n) noexcept -> KagariStatus {
        try { return (*static_cast<decltype(invoke)*>(data))(read, write, n); }
        catch (...) { return KAGARI_ERR_HOST_CALLBACK; }
    };
    return r.run(kagari_array_with_slice, borrow().as.root, type_code<T>, !std::is_const_v<T>, thunk, &invoke);
}

} // namespace kagari
