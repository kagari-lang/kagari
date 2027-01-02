package kagari

internal actual object Platform {
    actual var current: KagariRuntime?
        get() = Threads.actor
        set(value) { Threads.actor = value }

    actual fun thread(): Any = Threads.id

    actual fun version() = C.abi_version()

    actual fun capabilities() = C.capabilities()

    actual fun token(): Token = NativeToken(C.cancel_new())

    actual fun build(config: EngineBuilder): Engine = frame {
        val builder = Owned(C.engine_builder_new(), C::engine_builder_free)
        val hosts = mutableMapOf<String, HostBuilder<*>>()
        builder.use {
            frame {
                val ptr = pin(builder)
                check(C.engine_builder_set_jit(ptr, config.jit.ordinal, err))
                check(C.engine_builder_enable_std(ptr, config.std, err))
                check(C.engine_builder_require_patch_support(ptr, config.requirePatchSupport, err))
                config.limits?.let { check(C.engine_builder_set_limits(ptr, limits(it), err)) }
                for (spec in config.modules) {
                    Owned(C.module_builder_new(slice(spec.path)), C::module_builder_free).use { module ->
                        frame {
                            val m = pin(module)
                            spec.functions.forEach { function(m, it) }
                            for (host in spec.hosts) {
                                declare(m, host)
                                hosts["${spec.path}::${host.name}"] = host
                            }
                        }
                        check(C.engine_builder_add_module(ptr, module.consume(), err))
                    }
                }
            }
            check(C.engine_build(builder.consume(), out, err))
            NativeEngine(out.word(), hosts)
        }
    }
}

private fun Frame.function(module: Long, spec: FunctionSpec) {
    val desc = alloc(64)
    slice(spec.name, desc)
    signature(spec.signature, desc + 16)
    val callbacks = alloc(spec.callbacks.size * 24L)
    spec.callbacks.forEachIndexed { i, sig -> signature(sig, callbacks + i * 24L) }
    (desc + 48).word(callbacks)
    (desc + 56).word(spec.callbacks.size.toLong())
    transfer(spec) { data ->
        check(if (spec.sync != null) C.module_add_fn(module, desc, data, err)
            else C.module_add_pending_fn(module, desc, data, err))
    }
}

private fun Frame.declare(module: Long, host: HostBuilder<*>) {
    if (host.fields.size > 256 || host.methods.size > 256) invalid("Host exceeds static member trampoline table")
    val desc = alloc(32)
    slice(host.name, desc)
    val fields = alloc(host.fields.size * 56L)
    (desc + 16).word(fields)
    (desc + 24).word(host.fields.size.toLong())
    host.fields.forEachIndexed { index, field ->
        val record = fields + index * 56L
        slice(field.name, record)
        (record + 16).int(field.type.tag)
        (record + 24).word(C.member(0, index))
        if (field.prepare != null) {
            (record + 32).word(C.member(1, index))
            (record + 40).word(C.member(3, index))
            (record + 48).word(C.member(4, index))
        }
    }
    check(C.module_add_host_type(module, desc, err))
    host.methods.forEachIndexed { index, method ->
        val record = alloc(72)
        slice(host.name, record)
        slice(method.name, record + 16)
        signature(method.signature, record + 32)
        (record + 56).int(method.access.ordinal)
        (record + 64).word(C.member(2, index))
        check(C.module_add_host_method(module, record, err))
    }
}

private class NativeToken(ptr: Long) : Owned(ptr, C::cancel_free), Token {
    override fun copy() = frame { NativeToken(C.cancel_clone(pin(this@NativeToken))) }

    override fun trigger() = frame { C.cancel_trigger(pin(this@NativeToken)) }

    override fun cancelled() = frame { C.cancel_is_cancelled(pin(this@NativeToken)) }
}

private class NativeEngine(ptr: Long, val hosts: Map<String, HostBuilder<*>>) : Owned(ptr, C::engine_free), Engine {
    override fun copy() = frame { NativeEngine(C.engine_clone(pin(this@NativeEngine)), hosts) }

    override fun export(path: String) = frame { check(C.engine_export_declarations(pin(this@NativeEngine), slice(path), err)) }

    override fun compile(source: String, file: Boolean, cancel: Token?) = frame {
        val engine = pin(this@NativeEngine)
        check(if (file) C.engine_compile_file(engine, slice(source), pin(cancel), out, err)
            else C.engine_compile_source(engine, slice(source), pin(cancel), out, err))
        NativeProgram(out.word(), hosts)
    }

    override fun load(bytes: ByteArray, companions: List<ByteArray>?, cancel: Token?) = frame {
        val engine = pin(this@NativeEngine)
        if (companions == null) check(C.engine_load_bytes(engine, slice(bytes), pin(cancel), out, err))
        else {
            val parts = alloc(16L * companions.size)
            companions.forEachIndexed { i, part -> slice(part, parts + i * 16L) }
            check(C.engine_load_package(engine, slice(bytes), parts, companions.size.toLong(), pin(cancel), out, err))
        }
        NativeProgram(out.word(), hosts)
    }
}

internal class TypeId(ptr: Long, val host: HostBuilder<*>) : Owned(ptr, C::host_type_id_free)

private class NativeFunction(ptr: Long) : Owned(ptr, C::func_free), FunctionHandle {
    override fun signature() = frame {
        val fn = pin(this@NativeFunction)

        fun type(tag: Int) = KagariType.entries.first { it.tag == tag }
        Signature(List(C.func_param_count(fn).size()) { type(C.func_param_type(fn, it.toLong())) }, type(C.func_return_type(fn)))
    }
}

private class NativeProgram(ptr: Long, val hosts: Map<String, HostBuilder<*>>) : Owned(ptr, C::program_free), Program {
    override fun copy() = frame { NativeProgram(C.program_clone(pin(this@NativeProgram)), hosts) }

    override fun predecessor() = frame {
        check(C.program_patch_predecessor(pin(this@NativeProgram), out, err))
        if (out.word() == 0L) null else bytes()
    }

    override fun prepare(bytes: ByteArray, owners: List<ModuleIdentity>, cancel: Token?) = frame {
        val ids = alloc(owners.size * 32L)
        owners.forEachIndexed { i, owner ->
            val id = ids + i * 32L
            slice(owner.packageId, id)
            val segments = alloc(owner.segments.size * 16L)
            owner.segments.forEachIndexed { j, name -> slice(name, segments + j * 16L) }
            (id + 16).word(segments)
            (id + 24).word(owner.segments.size.toLong())
        }
        check(C.program_prepare_patch(pin(this@NativeProgram), slice(bytes), ids, owners.size.toLong(), pin(cancel), out, err))
        Owned(out.word(), C::prepared_update_free)
    }

    override fun publish(draft: Handle, cancel: Token?) = frame {
        val token = pin(cancel)
        check(C.program_publish(pin(this@NativeProgram), (draft as Owned).consume(), token, err))
    }

    override fun reload(source: String, cancel: Token?) = frame {
        check(C.program_reload_source(pin(this@NativeProgram), slice(source), pin(cancel), err))
    }

    override fun bind(path: String, mode: CallMode, expected: Signature?, optional: Boolean) = frame {
        val p = pin(this@NativeProgram)
        val sig = expected?.let { signature(it) } ?: 0L
        check(if (optional) C.program_try_bind_func(p, slice(path), mode.ordinal, sig, out, err)
            else C.program_bind_func(p, slice(path), mode.ordinal, sig, out, err))
        if (optional && out.word() == 0L) null else NativeFunction(out.word())
    }

    override fun host(path: String) = frame {
        check(C.program_bind_host_type(pin(this@NativeProgram), slice(path), out, err))
        val host = hosts[path] ?: run { C.host_type_id_free(out.word()); state("No receiver schema for $path") }
        TypeId(out.word(), host)
    }

    override fun actor(limits: Limits?, fixed: Boolean, data: Any?) = frame {
        transfer(data) { NativeActor(C.program_create_runtime(pin(this@NativeProgram), limits(limits), fixed, it).required()) }
    }
}
