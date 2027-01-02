#pragma once

#include <kagari.h>
#include <concepts>
#include <cstddef>
#include <cstdint>
#include <exception>
#include <functional>
#include <initializer_list>
#include <memory>
#include <new>
#include <optional>
#include <span>
#include <stdexcept>
#include <string>
#include <string_view>
#include <tuple>
#include <type_traits>
#include <utility>
#include <variant>
#include <vector>
#include <version>
#if (__cplusplus > 202002L || (defined(_MSVC_LANG) && _MSVC_LANG > 202002L)) && defined(__cpp_lib_expected)
#include <expected>
#define KAGARI_CPP_EXPECTED 1
#endif

namespace kagari {

static_assert(sizeof(KagariRoot) == 16 && sizeof(KagariVal) == 24 && offsetof(KagariVal, as) == 8);

inline uint32_t abi_version() noexcept { return kagari_abi_version(); }
inline uint32_t capabilities() noexcept { return kagari_capabilities(); }

struct Error {
    KagariStatus kind;
    std::string message;
    std::string code, location, conversion_stage, backtrace;

    Error(KagariStatus status, std::string text) : kind(status), message(std::move(text)) {}
};

#ifdef KAGARI_CPP_EXPECTED
#undef KAGARI_CPP_EXPECTED
template<class T> using Result = std::expected<T, Error>;
using Unexpected = std::unexpected<Error>;
#else
struct Unexpected { Error error; };

template<class T>
class [[nodiscard]] Result {
    using Stored = std::conditional_t<std::is_void_v<T>, std::monostate, T>;
    std::variant<Stored, Error> result_;

public:
    Result() requires std::default_initializable<Stored> = default;
    Result(Stored value) : result_(std::in_place_index<0>, std::move(value)) {}
    Result(Unexpected failure) : result_(std::in_place_index<1>, std::move(failure.error)) {}

    bool has_value() const noexcept { return result_.index() == 0; }
    explicit operator bool() const noexcept { return has_value(); }
    Error& error() & { return std::get<1>(result_); }
    const Error& error() const& { return std::get<1>(result_); }
    Error&& error() && { return std::get<1>(std::move(result_)); }

    decltype(auto) value() & {
        if (!has_value()) throw std::runtime_error(error().message);
        if constexpr (!std::is_void_v<T>) return std::get<0>(result_);
    }

    decltype(auto) value() const& {
        if (!has_value()) throw std::runtime_error(error().message);
        if constexpr (!std::is_void_v<T>) return std::get<0>(result_);
    }

    decltype(auto) value() && {
        if (!has_value()) throw std::runtime_error(error().message);
        if constexpr (!std::is_void_v<T>) return std::get<0>(std::move(result_));
    }

    decltype(auto) operator*() & { return value(); }
    decltype(auto) operator*() const& { return value(); }
    decltype(auto) operator*() && { return std::move(*this).value(); }
    T* operator->() requires (!std::is_void_v<T>) { return std::addressof(value()); }
    const T* operator->() const requires (!std::is_void_v<T>) { return std::addressof(value()); }
};
#endif

namespace detail {

template<auto Free> struct Deleter {
    template<class T> void operator()(T* ptr) const noexcept { Free(ptr); }
};

template<class T, auto Free> using Owner = std::unique_ptr<T, Deleter<Free>>;

template<class T> void destroy(void* p) noexcept {
    try { delete static_cast<T*>(p); } catch (...) { /* Destructors cannot report through C. */ }
}

inline KagariSlice slice(std::string_view s) noexcept {
    return {reinterpret_cast<const uint8_t*>(s.data()), s.size()};
}

inline std::string copy(KagariSlice s) {
    return s.len ? std::string(reinterpret_cast<const char*>(s.ptr), s.len) : std::string{};
}

inline std::string take_bytes(KagariBytes* bytes) {
    Owner<KagariBytes, kagari_bytes_free> owner(bytes);
    return copy(kagari_bytes_slice(bytes));
}

inline Unexpected fail(KagariStatus status, std::string message) {
    return Unexpected{Error(status, std::move(message))};
}

template<class F, class... A>
Result<void> check(F fn, A... args) {
    KagariError* raw = nullptr;
    auto status = fn(args..., &raw);
    Owner<KagariError, kagari_error_free> owner(raw);
    if (status == KAGARI_OK) return {};
    if (!raw) return fail(status, "Missing C ABI diagnostic");
    Error e(kagari_error_kind(raw), copy(kagari_error_message(raw)));
    e.code = copy(kagari_error_code(raw));
    e.location = copy(kagari_error_location(raw));
    e.conversion_stage = copy(kagari_error_conversion_stage(raw));
    e.backtrace = copy(kagari_error_backtrace(raw));
    return Unexpected{std::move(e)};
}

template<class T> T* required(T* p) {
    if (!p) throw std::bad_alloc();
    return p;
}

} // namespace detail

class CancelToken {
    detail::Owner<KagariCancel, kagari_cancel_free> token_;
    explicit CancelToken(KagariCancel* p) : token_(detail::required(p)) {}
    friend class ModuleBuilder;

public:
    CancelToken() : CancelToken(kagari_cancel_new()) {}
    CancelToken clone() const { return CancelToken(kagari_cancel_clone(token_.get())); }
    bool is_cancelled() const noexcept { return kagari_cancel_is_cancelled(token_.get()); }
    void trigger() const noexcept { kagari_cancel_trigger(token_.get()); }
    const KagariCancel* get() const noexcept { return token_.get(); }
};

namespace detail {
inline const KagariCancel* token(const CancelToken* c) noexcept { return c ? c->get() : nullptr; }
} // namespace detail

struct Unit { bool operator==(const Unit&) const = default; };
class Root;
class CallbackRoot;
// Signature markers. The actor validates the actual nominal type at use.
struct StructRoot {};
struct ArrayRoot {};
struct HostRoot {};

template<class T>
inline constexpr uint32_t type_code = []() -> uint32_t {
    using U = std::remove_cvref_t<T>;
    if constexpr (std::same_as<U, Unit> || std::same_as<U, void>) return KAGARI_VAL_UNIT;
    else if constexpr (std::same_as<U, bool>) return KAGARI_VAL_BOOL;
    else if constexpr (std::same_as<U, int8_t>) return KAGARI_VAL_I8;
    else if constexpr (std::same_as<U, int16_t>) return KAGARI_VAL_I16;
    else if constexpr (std::same_as<U, int32_t>) return KAGARI_VAL_I32;
    else if constexpr (std::same_as<U, int64_t>) return KAGARI_VAL_I64;
    else if constexpr (std::same_as<U, uint8_t>) return KAGARI_VAL_U8;
    else if constexpr (std::same_as<U, uint16_t>) return KAGARI_VAL_U16;
    else if constexpr (std::same_as<U, uint32_t>) return KAGARI_VAL_U32;
    else if constexpr (std::same_as<U, uint64_t>) return KAGARI_VAL_U64;
    else if constexpr (std::same_as<U, float>) return KAGARI_VAL_F32;
    else if constexpr (std::same_as<U, double>) return KAGARI_VAL_F64;
    else if constexpr (std::same_as<U, char32_t>) return KAGARI_VAL_CHAR;
    else if constexpr (std::same_as<U, std::string> || std::same_as<U, std::string_view>) return KAGARI_TYPE_STRING;
    else if constexpr (std::same_as<U, Root> || std::same_as<U, StructRoot>) return KAGARI_TYPE_STRUCT;
    else if constexpr (std::same_as<U, ArrayRoot>) return KAGARI_TYPE_ARRAY;
    else if constexpr (std::same_as<U, HostRoot>) return KAGARI_VAL_HOST_OBJ;
    else if constexpr (std::same_as<U, CallbackRoot>) return KAGARI_VAL_CALLBACK;
    else return UINT32_MAX;
}();

template<class T> concept Scalar = type_code<T> <= KAGARI_VAL_CHAR && !std::is_void_v<T> &&
                                  std::same_as<T, std::remove_cvref_t<T>>;

template<Scalar T> KagariVal val(T x) noexcept {
    KagariVal v{};
    v.tag = type_code<T>;
    if constexpr (std::same_as<T, float>) v.as.f32 = x;
    else if constexpr (std::same_as<T, double>) v.as.f64 = x;
    else if constexpr (std::signed_integral<T>) v.as.i64 = x;
    else if constexpr (std::unsigned_integral<T>) v.as.u64 = x;
    return v;
}

template<Scalar T> Result<T> scalar(const KagariVal& v) {
    if (v.tag != type_code<T>) return detail::fail(KAGARI_ERR_INVALID_ARGUMENT, "Unexpected scalar type");
    if constexpr (std::same_as<T, Unit>) return Unit{};
    else if constexpr (std::same_as<T, float>) return v.as.f32;
    else if constexpr (std::same_as<T, double>) return v.as.f64;
    else if constexpr (std::signed_integral<T>) return static_cast<T>(v.as.i64);
    else return static_cast<T>(v.as.u64);
}

struct Signature {
    std::vector<uint32_t> params;
    uint32_t result;

    KagariSignatureDesc descriptor() const noexcept { return {params.data(), params.size(), result}; }
};

namespace detail {
template<class S> struct Traits;

template<class R, class... A> struct Traits<R(A...)> {
    using Return = R;
    using Args = std::tuple<A...>;
    using Function = R(A...);
    static constexpr size_t count = sizeof...(A);
    static Signature signature() {
        static_assert(type_code<R> != UINT32_MAX && ((type_code<A> != UINT32_MAX) && ...));
        return {{type_code<A>...}, type_code<R>};
    }
};

template<class C, class R, class... A> struct Traits<R(C::*)(A...) const> : Traits<R(A...)> {};
template<class C, class R, class... A> struct Traits<R(C::*)(A...)> : Traits<R(A...)> {};
template<class C, class R, class... A> struct Traits<R(C::*)(A...) const noexcept> : Traits<R(A...)> {};
template<class C, class R, class... A> struct Traits<R(C::*)(A...) noexcept> : Traits<R(A...)> {};

template<class F> using Deduced = typename Traits<decltype(&F::operator())>::Function;
} // namespace detail

template<class S> Signature signature() { return detail::Traits<S>::signature(); }

} // namespace kagari
