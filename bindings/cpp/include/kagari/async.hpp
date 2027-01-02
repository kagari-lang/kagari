#pragma once

#include "runtime.hpp"
#include <coroutine>

namespace kagari {

enum class Completion : uint32_t {
    Accepted = KAGARI_COMPLETE_ACCEPTED,
    AlreadyCompleted = KAGARI_COMPLETE_ALREADY_COMPLETED,
    Retired = KAGARI_COMPLETE_RETIRED
};

// One retained reference per worker. No method frees or consumes another
// reference; the native endpoint arbitrates resolution, rejection and retirement.
template<class T> requires (Scalar<T> || std::same_as<T, std::string>)
class Completer {
    detail::Owner<KagariCompleter, kagari_completer_release> endpoint_;
    explicit Completer(const KagariCompleter* borrowed)
        : endpoint_(detail::required(kagari_completer_retain(borrowed))) {}
    friend class ModuleBuilder;

    template<class F, class... A> Result<Completion> finish(F fn, A... args) const {
        KagariCompleteOutcome out{};
        auto status = detail::check(fn, endpoint_.get(), args..., &out);
        if (!status) return Unexpected{std::move(status).error()};
        return static_cast<Completion>(out);
    }

public:
    using value_type = T;
    Completer retain() const { return Completer(endpoint_.get()); }
    Result<Completion> cancel() const { return finish(kagari_completer_cancel); }
    Result<Completion> reject(std::string_view reason) const {
        return finish(kagari_completer_reject, detail::slice(reason));
    }

    Result<Completion> resolve(const T& result) const {
        if constexpr (std::same_as<T, std::string>)
            return finish(kagari_completer_resolve_bytes, detail::slice(result));
        else return finish(kagari_completer_resolve_val, val(result));
    }
};

class Task {
    detail::Ticket lease_;
    explicit Task(detail::Ticket lease) : lease_(std::move(lease)) {}
    KagariTask* id() const noexcept { return lease_ ? lease_->task : nullptr; }
    friend class Runtime;

public:
    Result<bool> poll(Runtime& r) const {
        bool ready = false;
        auto status = r.run(kagari_task_poll, id(), &ready);
        if (!status) return Unexpected{std::move(status).error()};
        return ready;
    }

    Result<void> cancel(Runtime& r) const { return r.run(kagari_task_cancel, id()); }

    // Pending and foreign observations do not consume the task. The C table
    // retires terminal outcomes (including faults); free after take is a no-op.
    Result<Value> take_result(Runtime& r) { return r.invoke(kagari_task_take_result, id()); }
};

inline Result<Task> Runtime::submit(const Func& fn, const Args& args, const CancelToken* admission) {
    auto lease = std::make_unique<detail::Lease>(actor_);
    auto status = run(kagari_runtime_submit, fn.fn_.get(), args.data(), args.size(),
                      detail::token(admission), &lease->task);
    if (!status) return Unexpected{std::move(status).error()};
    return Task(detail::Ticket(lease.release()));
}

class ActorExecutor;

// The coroutine frame owns its observation. Destroying a suspended frame
// invalidates the executor's weak ticket without cancelling script execution.
class TaskAwaiter {
    struct Wait {
        Task task;
        std::coroutine_handle<> continuation{};
        std::optional<Result<Value>> result;
        explicit Wait(Task t) : task(std::move(t)) {}

        bool poll(Runtime& runtime) {
            auto ready = task.poll(runtime);
            if (!ready) result.emplace(Unexpected{std::move(ready).error()});
            else if (*ready) result.emplace(task.take_result(runtime));
            return result.has_value();
        }
    };

    ActorExecutor& executor_;
    std::shared_ptr<Wait> wait_;
    friend class ActorExecutor;

public:
    TaskAwaiter(ActorExecutor& executor, Task task)
        : executor_(executor), wait_(std::make_shared<Wait>(std::move(task))) {}
    TaskAwaiter(const TaskAwaiter&) = delete;
    TaskAwaiter(TaskAwaiter&&) = default;
    bool await_ready();
    void await_suspend(std::coroutine_handle<> continuation);
    Result<Value> await_resume() { return std::move(wait_->result.value()); }
};

// Keep the runtime and executor stable until all awaiting frames are gone.
// Only the actor loop calls drive_ready. Arm Runtime::set_waker before sleep;
// its callback should post a notification, never drive or resume a coroutine.
class ActorExecutor {
    Runtime& runtime_;
    std::vector<std::weak_ptr<TaskAwaiter::Wait>> waiting_;
    friend class TaskAwaiter;
    bool driving_ = false;

public:
    explicit ActorExecutor(Runtime& runtime) : runtime_(runtime) {}
    ActorExecutor(const ActorExecutor&) = delete;
    ActorExecutor& operator=(const ActorExecutor&) = delete;
    TaskAwaiter await(Task task) { return TaskAwaiter(*this, std::move(task)); }

    Result<DriveStatus> drive_ready() {
        if (std::exchange(driving_, true)) return detail::fail(KAGARI_ERR_INVALID_STATE, "Nested drive");
        struct Reset { bool& flag; ~Reset() { flag = false; } } reset{driving_};
        auto status = runtime_.drive_ready();
        if (!status) return status;
        // Resumption may append waits or destroy other frames. Do not hold
        // iterators across resume, or strong references to other continuations.
        size_t kept = 0;
        const size_t count = waiting_.size();
        for (size_t i = 0; i < count; ++i) {
            auto wait = waiting_[i].lock();
            if (!wait) continue;
            if (!wait->poll(runtime_)) waiting_[kept++] = wait;
            else {
                wait->continuation.resume();
                // A continuation can submit work even if the driver was idle.
                status = DriveStatus::Runnable;
            }
        }
        waiting_.erase(waiting_.begin() + static_cast<std::ptrdiff_t>(kept),
                       waiting_.begin() + static_cast<std::ptrdiff_t>(count));
        return status;
    }
};

inline bool TaskAwaiter::await_ready() { return wait_->poll(executor_.runtime_); }

inline void TaskAwaiter::await_suspend(std::coroutine_handle<> continuation) {
    wait_->continuation = continuation;
    executor_.waiting_.push_back(wait_);
}

} // namespace kagari
