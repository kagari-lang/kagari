#pragma once

#include "kagari/module.hpp"

namespace kagari {

enum class JitMode : uint32_t { Off = KAGARI_JIT_OFF, Eager = KAGARI_JIT_EAGER, Tiered = KAGARI_JIT_TIERED };
enum class Std : uint32_t {
    None = 0, Collections = KAGARI_STD_COLLECTIONS, Math = KAGARI_STD_MATH, Random = KAGARI_STD_RANDOM,
    Json = KAGARI_STD_JSON, Io = KAGARI_STD_IO, Debug = KAGARI_STD_DEBUG, All = KAGARI_STD_ALL
};

constexpr Std operator|(Std a, Std b) noexcept { return static_cast<Std>(static_cast<uint32_t>(a) | static_cast<uint32_t>(b)); }

struct ModuleIdentity {
    std::string package_id;
    std::vector<std::string> segments;
};

// Non-owning binary input. Unlike a C string, the entire length is significant.
class Bytes {
    KagariSlice data_;

public:
    explicit Bytes(KagariSlice data) : data_(data) {}
    Bytes(std::span<const uint8_t> data) : data_{data.data(), data.size()} {}
    Bytes(const std::vector<uint8_t>& data) : Bytes(std::span<const uint8_t>(data)) {}
    Bytes(std::string_view data) : data_(detail::slice(data)) {}
    Bytes(const std::string& data) : Bytes(std::string_view(data)) {}
    KagariSlice slice() const noexcept { return data_; }
};

class PreparedUpdate {
    detail::Owner<KagariPreparedUpdate, kagari_prepared_update_free> draft_;
    explicit PreparedUpdate(KagariPreparedUpdate* draft) : draft_(draft) {}
    friend class SharedProgram;
};

class SharedProgram {
    detail::Owner<KagariSharedProgram, kagari_program_free> program_;
    std::shared_ptr<const detail::Schemas> schemas_;
    friend class Engine;
    SharedProgram(KagariSharedProgram* p, std::shared_ptr<const detail::Schemas> schemas)
        : program_(detail::required(p)), schemas_(std::move(schemas)) {}

    template<bool Optional> auto lookup(std::string_view name, CallKind kind, const Signature* expected) const
        -> Result<std::conditional_t<Optional, std::optional<Func>, Func>> {
        auto sig = expected ? expected->descriptor() : KagariSignatureDesc{};
        KagariFunc* out = nullptr;
        auto status = detail::check(Optional ? kagari_program_try_bind_func : kagari_program_bind_func,
                                    program_.get(), detail::slice(name), static_cast<uint32_t>(kind),
                                    expected ? &sig : nullptr, &out);
        if (!status) return Unexpected{std::move(status).error()};
        if constexpr (Optional) return out ? std::optional<Func>(Func(out)) : std::nullopt;
        else return Func(out);
    }

public:
    SharedProgram clone() const { return SharedProgram(kagari_program_clone(program_.get()), schemas_); }

    Result<Func> bind(std::string_view name, CallKind kind = CallKind::Sync, const Signature* expected = nullptr) const {
        return lookup<false>(name, kind, expected);
    }

    template<class S> Result<Func> bind(std::string_view name, CallKind kind = CallKind::Sync) const {
        auto sig = signature<S>();
        return bind(name, kind, &sig);
    }

    Result<std::optional<Func>> try_bind(std::string_view name, CallKind kind = CallKind::Sync,
                                         const Signature* expected = nullptr) const {
        return lookup<true>(name, kind, expected);
    }

    template<class S> Result<std::optional<Func>> try_bind(std::string_view name, CallKind kind = CallKind::Sync) const {
        auto sig = signature<S>();
        return try_bind(name, kind, &sig);
    }

    Result<HostType> bind_host_type(std::string_view path) const {
        KagariHostTypeId* out = nullptr;
        auto status = detail::check(kagari_program_bind_host_type, program_.get(), detail::slice(path), &out);
        if (!status) return Unexpected{std::move(status).error()};
        for (const auto& schema : *schemas_) if (schema.path == path) return HostType(out, *schema.type);
        kagari_host_type_id_free(out);
        return detail::fail(KAGARI_ERR_BIND, "Host type has no C++ payload declaration");
    }

    Result<Runtime> create_runtime(ActorData data = {}, std::optional<Limits> limits = {}, bool fixed = false) const {
        auto actor = std::make_shared<detail::Actor>();
        auto slot = std::make_unique<detail::Slot>(detail::Slot{actor, std::move(data)});
        actor->rt = kagari_program_create_runtime(program_.get(), limits ? &*limits : nullptr, fixed,
                                                  slot.get(), detail::destroy<detail::Slot>);
        if (!actor->rt) return detail::fail(KAGARI_ERR_INVALID_STATE, "Cannot create actor");
        slot.release();
        return Runtime(std::move(actor));
    }

    Result<std::optional<std::string>> patch_predecessor() const {
        KagariBytes* digest = nullptr;
        auto status = detail::check(kagari_program_patch_predecessor, program_.get(), &digest);
        if (!status) return Unexpected{std::move(status).error()};
        if (!digest) return std::optional<std::string>{};
        return std::optional<std::string>(detail::take_bytes(digest));
    }

    Result<void> reload_source(std::string_view source, const CancelToken* cancel = nullptr) const {
        return detail::check(kagari_program_reload_source, program_.get(), detail::slice(source), detail::token(cancel));
    }

    Result<PreparedUpdate> prepare_patch(Bytes patch, std::span<const ModuleIdentity> owners,
                                         const CancelToken* cancel = nullptr) const {
        std::vector<std::vector<KagariSlice>> segments(owners.size());
        std::vector<KagariModuleIdentity> identities;
        for (size_t i = 0; i < owners.size(); ++i) {
            for (auto& segment : owners[i].segments) segments[i].push_back(detail::slice(segment));
            identities.push_back({detail::slice(owners[i].package_id), segments[i].data(), segments[i].size()});
        }
        KagariPreparedUpdate* draft = nullptr;
        auto status = detail::check(kagari_program_prepare_patch, program_.get(), patch.slice(), identities.data(),
                                    identities.size(), detail::token(cancel), &draft);
        if (!status) return Unexpected{std::move(status).error()};
        return PreparedUpdate(draft);
    }

    Result<void> publish(PreparedUpdate draft, const CancelToken* cancel = nullptr) const {
        return detail::check(kagari_program_publish, program_.get(), draft.draft_.release(), detail::token(cancel));
    }
};

class Engine {
    detail::Owner<KagariEngine, kagari_engine_free> engine_;
    std::shared_ptr<const detail::Schemas> schemas_;
    friend class EngineBuilder;
    Engine(KagariEngine* engine, std::shared_ptr<const detail::Schemas> schemas)
        : engine_(detail::required(engine)), schemas_(std::move(schemas)) {}

    template<class F, class... A> Result<SharedProgram> load(F fn, A... args) const {
        KagariSharedProgram* out = nullptr;
        auto status = detail::check(fn, engine_.get(), args..., &out);
        if (!status) return Unexpected{std::move(status).error()};
        return SharedProgram(out, schemas_);
    }

public:
    Engine clone() const { return Engine(kagari_engine_clone(engine_.get()), schemas_); }

    Result<void> export_declarations(std::string_view path) const {
        return detail::check(kagari_engine_export_declarations, engine_.get(), detail::slice(path));
    }

    Result<SharedProgram> compile_source(std::string_view source, const CancelToken* cancel = nullptr) const {
        return load(kagari_engine_compile_source, detail::slice(source), detail::token(cancel));
    }

    Result<SharedProgram> compile_file(std::string_view path, const CancelToken* cancel = nullptr) const {
        return load(kagari_engine_compile_file, detail::slice(path), detail::token(cancel));
    }

    Result<SharedProgram> load_bytes(Bytes bytes, const CancelToken* cancel = nullptr) const {
        return load(kagari_engine_load_bytes, bytes.slice(), detail::token(cancel));
    }

    Result<SharedProgram> load_package(Bytes base, std::span<const Bytes> companions, const CancelToken* cancel = nullptr) const {
        std::vector<KagariSlice> deps;
        for (auto bytes : companions) deps.push_back(bytes.slice());
        return load(kagari_engine_load_package, base.slice(), deps.data(), deps.size(), detail::token(cancel));
    }
};

class EngineBuilder {
    detail::Owner<KagariEngineBuilder, kagari_engine_builder_free> builder_{detail::required(kagari_engine_builder_new())};
    detail::Schemas schemas_;

public:
    Result<void> set_jit(JitMode mode) {
        return detail::check(kagari_engine_builder_set_jit, builder_.get(), static_cast<uint32_t>(mode));
    }

    Result<void> enable_std(Std groups) {
        return detail::check(kagari_engine_builder_enable_std, builder_.get(), static_cast<uint32_t>(groups));
    }

    Result<void> set_limits(Limits limits) {
        return detail::check(kagari_engine_builder_set_limits, builder_.get(), &limits);
    }

    Result<void> require_patch_support(bool required = true) {
        return detail::check(kagari_engine_builder_require_patch_support, builder_.get(), required);
    }

    Result<void> add_module(ModuleBuilder module) {
        schemas_.reserve(schemas_.size() + module.schemas_.size());
        auto status = detail::check(kagari_engine_builder_add_module, builder_.get(), module.module_.release());
        if (status) for (auto& schema : module.schemas_) schemas_.push_back(std::move(schema));
        return status;
    }

    Result<Engine> build() {
        auto schemas = std::make_shared<const detail::Schemas>(std::move(schemas_));
        KagariEngine* out = nullptr;
        auto status = detail::check(kagari_engine_build, builder_.release(), &out);
        if (!status) return Unexpected{std::move(status).error()};
        return Engine(out, std::move(schemas));
    }
};

} // namespace kagari
