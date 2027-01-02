namespace Kagari;

public enum Completion : uint
{
    Accepted = KAGARI_COMPLETE_ACCEPTED,
    AlreadyCompleted = KAGARI_COMPLETE_ALREADY_COMPLETED,
    Retired = KAGARI_COMPLETE_RETIRED
}

// Each worker owns a retained endpoint and its own clone of the producer token.
public sealed class Completer : IDisposable
{
    private readonly Owner<KagariCompleter> endpoint;
    private readonly Owner<KagariCancel> cancel;
    internal unsafe Completer(KagariCompleter* ptr, KagariCancel* token)
    {
        endpoint = new(kagari_completer_retain(ptr), kagari_completer_release);
        cancel = new(kagari_cancel_clone(token), kagari_cancel_free);
    }

    public unsafe Completer Retain()
    {
        using var handle = endpoint.Acquire();
        using var token = cancel.Acquire();
        return new(handle.Ptr, token.Ptr);
    }

    public unsafe bool IsCancelled
    {
        get
        {
            using var token = cancel.Acquire();
            return kagari_cancel_is_cancelled(token.Ptr) != 0;
        }
    }

    public unsafe Completion Resolve(Value result)
    {
        using var handle = endpoint.Acquire();
        using var inputs = new Inputs();
        KagariError* e;
        uint outcome;
        var code = result.Kind == Kind.String
            ? kagari_completer_resolve_bytes(handle.Ptr, inputs.Slice(result.As<string>()), &outcome, &e)
            : kagari_completer_resolve_val(handle.Ptr, Bridge.Scalar(result), &outcome, &e);
        Check(code, e);
        return (Completion)outcome;
    }

    public unsafe Completion Reject(string message)
    {
        using var handle = endpoint.Acquire();
        using var inputs = new Inputs();
        KagariError* e;
        uint outcome;
        Check(kagari_completer_reject(handle.Ptr, inputs.Slice(message), &outcome, &e), e);
        return (Completion)outcome;
    }

    public unsafe Completion Cancel()
    {
        using var handle = endpoint.Acquire();
        KagariError* e;
        uint outcome;
        Check(kagari_completer_cancel(handle.Ptr, &outcome, &e), e);
        return (Completion)outcome;
    }

    public void Dispose()
    {
        endpoint.Dispose();
        cancel.Dispose();
    }

    public void Run(AsyncProvider provider, Value[] args) => _ = CompleteAsync(provider, args);

    private async Task CompleteAsync(AsyncProvider provider, Value[] args)
    {
        using (this)
        using (var cts = new CancellationTokenSource())
        {
            try
            {
                var work = provider(args, cts.Token);
                // The ABI has a cancellation query, not a token subscription. Poll only
                // while this producer is pending; driver readiness uses native wakeups.

                while (!work.IsCompleted)
                {
                    if (IsCancelled)
                    {
                        cts.Cancel();
                        Cancel();
                        return;
                    }
                    var tick = Task.Delay(10);
                    if (await Task.WhenAny(work, tick).ConfigureAwait(false) == work) break;
                }
                Resolve(await work.ConfigureAwait(false));
            }
            catch (OperationCanceledException) { Cancel(); }
            catch (Exception error)
            {
                try { Reject(error.Message); }
                catch { Cancel(); }
            }
        }
    }
}
