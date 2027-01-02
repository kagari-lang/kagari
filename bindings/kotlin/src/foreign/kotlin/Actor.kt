package kagari

internal class NativeActor(private val rt: Long) : Actor {
    override fun close() = C.runtime_free(rt)

    override fun data(data: Any?) = frame { transfer(data) { check(C.runtime_set_actor_data(rt, it, err)) } }

    override fun entry(cancel: Token) = frame {
        val failed = alloc(1)
        check(C.runtime_run_entry(rt, pin(cancel), out, failed, err))
        Entry(read(out), C.get(failed, 1) != 0L)
    }

    override fun call(fn: FunctionHandle, args: List<Any>, cancel: Token) = frame {
        check(C.runtime_call(rt, pin(fn), arguments(args), args.size.toLong(), pin(cancel), out, err))
        read(out)
    }

    override fun callback(root: Lease, args: List<Any>, cancel: Token) = frame {
        check(C.runtime_call_callback(rt, root(root), arguments(args), args.size.toLong(), pin(cancel), out, err))
        read(out)
    }

    override fun scoped(fn: FunctionHandle, type: Handle, payload: Any, args: List<Any>, cancel: Token) = frame {
        val receiver = Loans.lend(type, payload)
        try {
            borrowed(receiver) {
                check(C.runtime_call_scoped(rt, pin(fn), pin(type), it, arguments(args), args.size.toLong(), pin(cancel), out, err))
                read(out)
            }
        } finally { Loans.release(payload) }
    }

    override fun register(type: Handle, payload: Any) = frame {
        val id = pin(type)
        transfer(Loans.lend(type, payload), { Loans.release(payload) }) {
            check(C.runtime_register_host(rt, id, it, out, err))
        }
        Owned(out.word(), C::registered_host_free)
    }

    override fun remove(registration: Handle) = frame { check(C.runtime_remove_host(rt, pin(registration), err)) }

    override fun proxy(registration: Handle) = frame {
        check(C.runtime_root_host(rt, pin(registration), out, err))
        RawRoot(14, out)
    }

    override fun string(text: String) = frame {
        check(C.string_new(rt, slice(text), out, err))
        RawRoot(13, out)
    }

    override fun copyString(root: Lease) = frame {
        check(C.string_copy(rt, root(root), out, err))
        bytes().decodeToString(throwOnInvalidSequence = true)
    }

    override fun clone(root: Lease) = frame {
        check(C.root_clone(rt, root(root), out, err))
        RawRoot((root as RawRoot).tag, out)
    }

    override fun drop(root: Lease) = frame { check(C.root_drop(rt, root(root))) }

    override fun field(root: Lease, name: String) = frame {
        check(C.struct_get_field(rt, root(root), slice(name), out, err))
        read(out)
    }

    override fun visit(root: Lease, type: KagariType, writable: Boolean, block: (Slice) -> Unit) = frame {
        borrowed(Visitor(type, block)) { check(C.array_with_slice(rt, root(root), type.tag, writable, it, err)) }
    }

    override fun submit(fn: FunctionHandle, args: List<Any>, cancel: Token): Observation = frame {
        check(C.runtime_submit(rt, pin(fn), arguments(args), args.size.toLong(), pin(cancel), out, err))
        NativeTask(rt, out.word().required())
    }

    override fun drive() = frame {
        check(C.runtime_drive_ready(rt, out, err))
        Drive.entries[out.int()]
    }

    override fun arm(wake: () -> Unit) = frame { transfer(wake) { check(C.runtime_set_waker(rt, it, err)) } }
}

private class NativeTask(val rt: Long, var ptr: Long) : Observation {
    override fun poll() = frame {
        check(C.task_poll(rt, ptr.required(), out, err))
        C.get(out, 1) != 0L
    }

    override fun cancel() = frame { check(C.task_cancel(rt, ptr.required(), err)) }

    override fun take() = frame {
        val status = C.task_take_result(rt, ptr.required(), out, err)
        if (status != KagariException.Kind.INVALID_STATE.status) ptr = 0
        check(status)
        read(out)
    }

    override fun close() {
        if (ptr != 0L) C.task_free(rt, ptr)
        ptr = 0
    }
}
