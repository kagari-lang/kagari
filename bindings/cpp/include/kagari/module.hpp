#pragma once

#include "async.hpp"

namespace kagari {

// Valid only on the current synchronous provider stack. Context-local strings
// and callbacks are borrowed; only retain() creates an actor-owned lease.
class Context {
    KagariNativeCtx* ctx_;
    detail::Slot& slot_;
    friend class ModuleBuilder;
    explicit Context(KagariNativeCtx* ctx)
        : ctx_(ctx), slot_(*detail::required(static_cast<detail::Slot*>(kagari_ctx_actor_data(ctx)))) {}

public:
    Context(const Context&) = delete;
    Context& operator=(const Context&) = delete;
    bool is_cancelled() const noexcept { return kagari_ctx_is_cancelled(ctx_); }
    KagariStatus set_error(std::string_view reason) const noexcept {
        return kagari_ctx_set_error(ctx_, detail::slice(reason));
    }

    template<class T, class F> Result<void> with_actor_data(F&& visit) {
        if (*slot_.data.type_ != typeid(T) || !slot_.data.data_)
            return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Actor data type mismatch");
        if (std::exchange(slot_.borrowed, true)) return detail::fail(KAGARI_ERR_INVALID_STATE, "Actor data busy");
        struct Reset { bool& flag; ~Reset() { flag = false; } } reset{slot_.borrowed};
        std::invoke(visit, *static_cast<T*>(slot_.data.data_.get()));
        return {};
    }

    Result<KagariVal> string(std::string_view text) {
        KagariRoot out{};
        auto status = detail::check(kagari_ctx_string_new, ctx_, detail::slice(text), &out);
        if (!status) return Unexpected{std::move(status).error()};
        return detail::handle(out);
    }

    Result<std::string> string_copy(KagariVal v) {
        if (v.tag != KAGARI_VAL_ROOT) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Expected string");
        KagariBytes* out = nullptr;
        auto status = detail::check(kagari_ctx_string_copy, ctx_, v.as.root, &out);
        if (!status) return Unexpected{std::move(status).error()};
        return detail::take_bytes(out);
    }

    Result<Root> retain(KagariVal v) {
        if (v.tag != KAGARI_VAL_ROOT && v.tag != KAGARI_VAL_CALLBACK)
            return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Expected temporary lease");
        auto lease = std::make_unique<detail::Lease>(slot_.actor.lock());
        KagariRoot out{};
        auto status = detail::check(kagari_ctx_root_retain, ctx_, v.as.root, &out);
        if (!status) return Unexpected{std::move(status).error()};
        lease->value = detail::handle(out, v.tag);
        return Root(detail::Ticket(lease.release()));
    }

    Result<CallbackRoot> retain_callback(KagariVal v) {
        if (v.tag != KAGARI_VAL_CALLBACK) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Expected callback");
        auto owner = retain(v);
        if (!owner) return Unexpected{std::move(owner).error()};
        return CallbackRoot(std::move(*owner));
    }

    Result<KagariVal> call_callback(KagariVal cb, const Args& args = {}) {
        if (slot_.borrowed) return detail::fail(KAGARI_ERR_INVALID_STATE, "Release actor data before reentry");
        if (cb.tag != KAGARI_VAL_CALLBACK) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Expected callback");
        KagariVal out{};
        auto status = detail::check(kagari_ctx_call_callback, ctx_, cb.as.root, args.data(), args.size(), &out);
        if (!status) return Unexpected{std::move(status).error()};
        return out;
    }
};

// Field adapters have no userdata in the ABI. Bind stateless operations at
// compile time, with fallible preparation and an infallible commit.
template<class T> class Field {
    std::string name_;
    KagariFieldDesc desc_{};
    friend class ModuleBuilder;
    explicit Field(std::string name) : name_(std::move(name)) {}

public:
    template<auto Get> static Field readonly(std::string name) {
        using V = std::remove_cvref_t<std::invoke_result_t<decltype(Get), const T&>>;
        static_assert(Scalar<V>);
        Field field(std::move(name));
        field.desc_.value_type = type_code<V>;
        field.desc_.get = [](const void* p, KagariVal* out) noexcept -> KagariStatus {
            try {
                *out = val(std::invoke(Get, *static_cast<const T*>(p)));
                return KAGARI_OK;
            } catch (...) { return KAGARI_ERR_HOST_CALLBACK; }
        };
        return field;
    }

    template<auto Get, auto Prepare, auto Commit> static Field writable(std::string name) {
        using V = std::remove_cvref_t<std::invoke_result_t<decltype(Get), const T&>>;
        using Change = std::invoke_result_t<decltype(Prepare), const T&, V>;
        static_assert(std::is_object_v<Change> && std::is_nothrow_invocable_v<decltype(Commit), T&, const Change&>);
        static_assert(std::is_void_v<std::invoke_result_t<decltype(Commit), T&, const Change&>>);
        auto field = readonly<Get>(std::move(name));
        field.desc_.prepare = [](const void* p, KagariVal value, void** out) noexcept -> KagariStatus {
            try {
                *out = new Change(std::invoke(Prepare, *static_cast<const T*>(p), scalar<V>(value).value()));
                return KAGARI_OK;
            } catch (...) { return KAGARI_ERR_HOST_CALLBACK; }
        };
        field.desc_.commit = [](void* p, void* change) noexcept {
            std::invoke(Commit, *static_cast<T*>(p), *static_cast<const Change*>(change));
        };
        field.desc_.drop_prepared = detail::destroy<Change>;
        return field;
    }
};

namespace detail {
struct Schema {
    std::string path;
    const std::type_info* type;
};
using Schemas = std::vector<Schema>;

template<class T> auto decode(Context* ctx, KagariVal v) {
    if constexpr (type_code<T> == KAGARI_TYPE_STRING) {
        if (ctx) return ctx->string_copy(v).value();
        if (v.tag != KAGARI_VAL_BYTES) throw std::invalid_argument("Expected detached string");
        return copy(v.as.bytes);
    } else return scalar<std::remove_cvref_t<T>>(v).value();
}

template<class S, size_t... I>
auto inputs(Context* ctx, std::span<const KagariVal> args, std::index_sequence<I...>) {
    if (args.size() != sizeof...(I)) throw std::invalid_argument("Provider arity mismatch");
    using A = typename Traits<S>::Args;
    return std::tuple{decode<std::tuple_element_t<I, A>>(ctx, args[I])...};
}

// Keep copied strings alive while selecting the exact declared overload,
// including when a returned view aliases one of the inputs.
template<class A, class Stored> decltype(auto) argument(Stored& value) {
    if constexpr (std::same_as<std::remove_cvref_t<A>, std::string_view>) return std::string_view(value);
    else return std::forward<A>(value);
}

template<class S, class F> KagariVal dispatch(Context* ctx, F& fn, std::span<const KagariVal> args) {
    using R = typename Traits<S>::Return;
    using A = typename Traits<S>::Args;
    constexpr auto indices = std::make_index_sequence<Traits<S>::count>{};
    auto values = inputs<S>(ctx, args, indices);
    auto invoke = [&]<size_t... I>(std::index_sequence<I...>) -> decltype(auto) {
        return std::invoke(fn, argument<std::tuple_element_t<I, A>>(std::get<I>(values))...);
    };
    if constexpr (std::is_void_v<R>) {
        invoke(indices);
        return val(Unit{});
    } else if constexpr (type_code<R> == KAGARI_TYPE_STRING) {
        if (!ctx) throw std::invalid_argument("String requires a provider context");
        return ctx->string(invoke(indices)).value();
    } else return val(static_cast<R>(invoke(indices)));
}

template<class S, size_t... I> auto pending_signature(std::index_sequence<I...>) {
    using A = typename Traits<S>::Args;
    using Endpoint = std::tuple_element_t<sizeof...(I) + 1, A>;
    using R = typename Endpoint::value_type;
    static_assert(std::same_as<std::tuple_element_t<sizeof...(I), A>, CancelToken>);
    return std::type_identity<R(std::tuple_element_t<I, A>...)>{};
}
} // namespace detail

// Providers and their captured state may be used concurrently by different
// actors. Capture owned thread-safe state, not references to short-lived data.
class ModuleBuilder {
    detail::Owner<KagariModuleBuilder, kagari_module_builder_free> module_;
    std::string path_;
    detail::Schemas schemas_;
    friend class EngineBuilder;

    template<class F> static KagariStatus sync(void* p, KagariNativeCtx* ctx, const KagariVal* args,
                                               size_t n, KagariVal* out, KagariError**) noexcept {
        try {
            Context context(ctx);
            Result<KagariVal> result = std::invoke(*static_cast<F*>(p), context, std::span(args, n));
            if (!result) {
                context.set_error(result.error().message);
                return KAGARI_ERR_HOST_CALLBACK;
            }
            *out = *result;
            return KAGARI_OK;
        } catch (const std::exception& e) {
            kagari_ctx_set_error(ctx, detail::slice(e.what()));
        } catch (...) { kagari_ctx_set_error(ctx, detail::slice("C++ provider exception")); }
        return KAGARI_ERR_HOST_CALLBACK;
    }

    template<class S, class F> static KagariStatus pending(void* p, const KagariVal* args, size_t n,
            const KagariCancel* token, KagariCompleter* done, KagariError**) noexcept {
        try {
            using Traits = detail::Traits<S>;
            using R = typename Traits::Return;
            constexpr auto indices = std::make_index_sequence<Traits::count>{};
            auto values = detail::inputs<S>(nullptr, {args, n}, indices);
            [&]<size_t... I>(std::index_sequence<I...>) {
                std::invoke(*static_cast<F*>(p),
                            detail::argument<std::tuple_element_t<I, typename Traits::Args>>(std::get<I>(values))...,
                            CancelToken(kagari_cancel_clone(token)), Completer<R>(done));
            }(indices);
            return KAGARI_OK;
        } catch (...) { return KAGARI_ERR_HOST_CALLBACK; }
    }

public:
    explicit ModuleBuilder(std::string_view path)
        : module_(kagari_module_builder_new(detail::slice(path))), path_(path) {
        if (!module_) throw std::invalid_argument("Cannot create Kagari module");
    }

    // Dynamic callback: (Context&, span<const KagariVal>) -> Result<KagariVal>.
    // Additional signatures are in CALLBACK parameter order.
    template<class F> Result<void> add_fn(std::string_view name, const Signature& sig, F fn,
                                         std::span<const Signature> callbacks = {}) {
        std::vector<KagariSignatureDesc> nested;
        for (const auto& cb : callbacks) nested.push_back(cb.descriptor());
        KagariFnDesc desc{detail::slice(name), sig.descriptor(), KAGARI_EFFECT_CONTEXT, nested.data(), nested.size()};
        auto data = std::make_unique<F>(std::move(fn));
        auto status = detail::check(kagari_module_add_fn, module_.get(), &desc, sync<F>, data.get(), detail::destroy<F>);
        if (status) data.release();
        return status;
    }

    // Use add_fn<R(A...)> to disambiguate generic or overloaded callables.
    template<class S, class F> Result<void> add_fn(std::string_view name, F fn) {
        return add_fn(name, signature<S>(), [f = std::move(fn)](Context& ctx, std::span<const KagariVal> args) mutable {
            return detail::dispatch<S>(&ctx, f, args);
        });
    }

    template<class F> Result<void> add_fn(std::string_view name, F fn) {
        return add_fn<detail::Deduced<F>>(name, std::move(fn));
    }

    // S is the awaited signature; dispatch appends an owned token and endpoint.
    template<class S, class F> Result<void> add_async_fn(std::string_view name, F fn) {
        auto sig = signature<S>();
        KagariFnDesc desc{detail::slice(name), sig.descriptor(), KAGARI_EFFECT_CONTEXT, nullptr, 0};
        auto data = std::make_unique<F>(std::move(fn));
        auto status = detail::check(kagari_module_add_pending_fn, module_.get(), &desc, pending<S, F>,
                                    data.get(), detail::destroy<F>);
        if (status) data.release();
        return status;
    }

    template<class F> Result<void> add_async_fn(std::string_view name, F fn) {
        using S = detail::Deduced<F>;
        constexpr auto count = detail::Traits<S>::count;
        static_assert(count >= 2);
        using Sig = decltype(detail::pending_signature<S>(std::make_index_sequence<count - 2>{}));
        return add_async_fn<typename Sig::type>(name, std::move(fn));
    }

    template<class T> Result<void> add_host_type(std::string_view name, std::initializer_list<Field<T>> fields = {}) {
        static_assert(std::same_as<T, std::remove_cvref_t<T>> && std::is_object_v<T>);
        std::vector<KagariFieldDesc> raw;
        for (const auto& field : fields) {
            raw.push_back(field.desc_);
            raw.back().name = detail::slice(field.name_);
        }
        KagariHostTypeDesc desc{detail::slice(name), raw.data(), raw.size()};
        detail::Schema schema{path_ + "::" + std::string(name), &typeid(T)};
        schemas_.reserve(schemas_.size() + 1);
        auto status = detail::check(kagari_module_add_host_type, module_.get(), &desc);
        if (status) schemas_.push_back(std::move(schema));
        return status;
    }

    // A const receiver selects shared access. S excludes the receiver.
    template<class T, class S, auto Method> Result<void> add_method(std::string_view receiver, std::string_view name) {
        auto path = path_ + "::" + std::string(receiver);
        bool matches = false;
        for (const auto& s : schemas_) if (s.path == path && *s.type == typeid(T)) matches = true;
        if (!matches) return detail::fail(KAGARI_ERR_CONFIG, "Undeclared receiver or wrong C++ payload");
        auto sig = signature<S>();
        auto thunk = +[](void* data, const KagariVal* args, size_t n, KagariVal* out) noexcept -> KagariStatus {
            try {
                auto method = [data](auto... a) -> decltype(auto) { return std::invoke(Method, *static_cast<T*>(data), a...); };
                *out = detail::dispatch<S>(nullptr, method, {args, n});
                return KAGARI_OK;
            } catch (...) { return KAGARI_ERR_HOST_CALLBACK; }
        };
        KagariHostMethodDesc desc{detail::slice(receiver), detail::slice(name), sig.descriptor(),
                                  std::is_const_v<T> ? KAGARI_HOST_SHARED : KAGARI_HOST_UNIQUE, thunk};
        return detail::check(kagari_module_add_host_method, module_.get(), &desc);
    }
};

} // namespace kagari
