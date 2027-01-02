// Generated from kagari.h by tool/generate.dart. Do not edit.
// dart format off
import 'dart:ffi';

const CALL_ASYNC = 1;
const CALL_SCOPED = 2;
const CALL_SYNC = 0;
const CAPI_ABI_VERSION = 1;
const CAP_CANCELLATION = 8;
const CAP_JIT = 2;
const CAP_SOURCE = 1;
const CAP_STDLIB = 4;
const COMPLETE_ACCEPTED = 0;
const COMPLETE_ALREADY_COMPLETED = 1;
const COMPLETE_RETIRED = 2;
const DRIVE_IDLE = 0;
const DRIVE_RUNNABLE = 1;
const DRIVE_WAITING = 2;
const EFFECT_CONTEXT = 0;
const ERR_BIND = 7;
const ERR_CANCELLED = 10;
const ERR_COMPILE = 4;
const ERR_CONFIG = 3;
const ERR_HOST_CALLBACK = 11;
const ERR_INVALID_ARGUMENT = 1;
const ERR_INVALID_STATE = 2;
const ERR_LINK = 6;
const ERR_PANIC = 255;
const ERR_RELOAD_CONFLICT = 8;
const ERR_RUNTIME_FAULT = 9;
const ERR_UNSUPPORTED = 12;
const ERR_VERIFY = 5;
const HOST_SHARED = 0;
const HOST_UNIQUE = 1;
const JIT_EAGER = 1;
const JIT_OFF = 0;
const JIT_TIERED = 2;
const OK = 0;
const STD_ALL = (((((STD_COLLECTIONS | STD_MATH) | STD_RANDOM) | STD_JSON) | STD_IO) | STD_DEBUG);
const STD_COLLECTIONS = (1 << 0);
const STD_DEBUG = (1 << 5);
const STD_IO = (1 << 4);
const STD_JSON = (1 << 3);
const STD_MATH = (1 << 1);
const STD_RANDOM = (1 << 2);
const TYPE_ARRAY = 18;
const TYPE_STRING = 16;
const TYPE_STRUCT = 17;
const VAL_BOOL = 1;
const VAL_BYTES = 19;
const VAL_CALLBACK = 15;
const VAL_CHAR = 12;
const VAL_F32 = 10;
const VAL_F64 = 11;
const VAL_HOST_OBJ = 14;
const VAL_I16 = 3;
const VAL_I32 = 4;
const VAL_I64 = 5;
const VAL_I8 = 2;
const VAL_ROOT = 13;
const VAL_U16 = 7;
const VAL_U32 = 8;
const VAL_U64 = 9;
const VAL_U8 = 6;
const VAL_UNIT = 0;
final class KagariBytes extends Opaque {}
final class KagariCancel extends Opaque {}
final class KagariCompleter extends Opaque {}
final class KagariEngine extends Opaque {}
final class KagariEngineBuilder extends Opaque {}
final class KagariError extends Opaque {}
final class KagariFunc extends Opaque {}
final class KagariHostTypeId extends Opaque {}
final class KagariModuleBuilder extends Opaque {}
final class KagariNativeCtx extends Opaque {}
final class KagariPreparedUpdate extends Opaque {}
final class KagariRegisteredHost extends Opaque {}
final class KagariRuntime extends Opaque {}
final class KagariSharedProgram extends Opaque {}
final class KagariTask extends Opaque {}

final class KagariRoot extends Struct {
  @Uint64()
  external int actorId;
  @Uint32()
  external int slot;
  @Uint32()
  external int generation;
}

typedef KagariArrayVisitor = Uint32 Function(Pointer<Void>, Pointer<Void>, Pointer<Void>, Size);

final class KagariSlice extends Struct {
  external Pointer<Uint8> ptr;
  @Size()
  external int len;
}


final class KagariPayload extends Union {
  @Int64()
  external int i64;
  @Uint64()
  external int u64;
  @Float()
  external double f32;
  @Double()
  external double f64;
  external KagariRoot root;
  external KagariSlice bytes;
}


final class KagariVal extends Struct {
  @Uint32()
  external int tag;
  @Uint32()
  external int reserved;
  external KagariPayload payload;
}


final class KagariRuntimeLimits extends Struct {
  @Size()
  external int maxStackBytes;
  @Size()
  external int maxHeapBytes;
}


final class KagariSignatureDesc extends Struct {
  external Pointer<Uint32> params;
  @Size()
  external int paramCount;
  @Uint32()
  external int returnType;
}


final class KagariFnDesc extends Struct {
  external KagariSlice name;
  external KagariSignatureDesc signature;
  @Uint32()
  external int effects;
  external Pointer<KagariSignatureDesc> callbacks;
  @Size()
  external int callbackCount;
}

typedef KagariHostFn = Uint32 Function(Pointer<Void>, Pointer<KagariNativeCtx>, Pointer<KagariVal>, Size, Pointer<KagariVal>, Pointer<Pointer<KagariError>>);
typedef KagariDropFn = Void Function(Pointer<Void>);
typedef KagariHostMethodFn = Uint32 Function(Pointer<Void>, Pointer<KagariVal>, Size, Pointer<KagariVal>);

final class KagariHostMethodDesc extends Struct {
  external KagariSlice receiver;
  external KagariSlice name;
  external KagariSignatureDesc signature;
  @Uint32()
  external int access;
  external Pointer<NativeFunction<KagariHostMethodFn>> invoke;
}

typedef KagariHostGetFn = Uint32 Function(Pointer<Void>, Pointer<KagariVal>);
typedef KagariHostPrepareFn = Uint32 Function(Pointer<Void>, KagariVal, Pointer<Pointer<Void>>);
typedef KagariHostCommitFn = Void Function(Pointer<Void>, Pointer<Void>);

final class KagariFieldDesc extends Struct {
  external KagariSlice name;
  @Uint32()
  external int valueType;
  external Pointer<NativeFunction<KagariHostGetFn>> get;
  external Pointer<NativeFunction<KagariHostPrepareFn>> prepare;
  external Pointer<NativeFunction<KagariHostCommitFn>> commit;
  external Pointer<NativeFunction<KagariDropFn>> dropPrepared;
}


final class KagariHostTypeDesc extends Struct {
  external KagariSlice name;
  external Pointer<KagariFieldDesc> fields;
  @Size()
  external int fieldCount;
}

typedef KagariAsyncHostFn = Uint32 Function(Pointer<Void>, Pointer<KagariVal>, Size, Pointer<KagariCancel>, Pointer<KagariCompleter>, Pointer<Pointer<KagariError>>);

final class KagariModuleIdentity extends Struct {
  external KagariSlice packageId;
  external Pointer<KagariSlice> segments;
  @Size()
  external int segmentCount;
}

typedef KagariWakeFn = Void Function(Pointer<Void>);
final class Api {
  final DynamicLibrary library;
  Api(this.library);
  late final abiVersion = library.lookupFunction<Uint32 Function(), int Function()>('kagari_abi_version');
  late final arrayWithSlice = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariRoot, Uint32, Bool, Pointer<NativeFunction<KagariArrayVisitor>>, Pointer<Void>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, KagariRoot, int, bool, Pointer<NativeFunction<KagariArrayVisitor>>, Pointer<Void>, Pointer<Pointer<KagariError>>)>('kagari_array_with_slice');
  late final bytesFree = library.lookupFunction<Void Function(Pointer<KagariBytes>), void Function(Pointer<KagariBytes>)>('kagari_bytes_free');
  late final bytesSlice = library.lookupFunction<KagariSlice Function(Pointer<KagariBytes>), KagariSlice Function(Pointer<KagariBytes>)>('kagari_bytes_slice');
  late final cancelClone = library.lookupFunction<Pointer<KagariCancel> Function(Pointer<KagariCancel>), Pointer<KagariCancel> Function(Pointer<KagariCancel>)>('kagari_cancel_clone');
  late final cancelFree = library.lookupFunction<Void Function(Pointer<KagariCancel>), void Function(Pointer<KagariCancel>)>('kagari_cancel_free');
  late final cancelIsCancelled = library.lookupFunction<Bool Function(Pointer<KagariCancel>), bool Function(Pointer<KagariCancel>)>('kagari_cancel_is_cancelled');
  late final cancelNew = library.lookupFunction<Pointer<KagariCancel> Function(), Pointer<KagariCancel> Function()>('kagari_cancel_new');
  late final cancelTrigger = library.lookupFunction<Void Function(Pointer<KagariCancel>), void Function(Pointer<KagariCancel>)>('kagari_cancel_trigger');
  late final capabilities = library.lookupFunction<Uint32 Function(), int Function()>('kagari_capabilities');
  late final completerCancel = library.lookupFunction<Uint32 Function(Pointer<KagariCompleter>, Pointer<Uint32>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariCompleter>, Pointer<Uint32>, Pointer<Pointer<KagariError>>)>('kagari_completer_cancel');
  late final completerReject = library.lookupFunction<Uint32 Function(Pointer<KagariCompleter>, KagariSlice, Pointer<Uint32>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariCompleter>, KagariSlice, Pointer<Uint32>, Pointer<Pointer<KagariError>>)>('kagari_completer_reject');
  late final completerRelease = library.lookupFunction<Void Function(Pointer<KagariCompleter>), void Function(Pointer<KagariCompleter>)>('kagari_completer_release');
  late final completerResolveBytes = library.lookupFunction<Uint32 Function(Pointer<KagariCompleter>, KagariSlice, Pointer<Uint32>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariCompleter>, KagariSlice, Pointer<Uint32>, Pointer<Pointer<KagariError>>)>('kagari_completer_resolve_bytes');
  late final completerResolveVal = library.lookupFunction<Uint32 Function(Pointer<KagariCompleter>, KagariVal, Pointer<Uint32>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariCompleter>, KagariVal, Pointer<Uint32>, Pointer<Pointer<KagariError>>)>('kagari_completer_resolve_val');
  late final completerRetain = library.lookupFunction<Pointer<KagariCompleter> Function(Pointer<KagariCompleter>), Pointer<KagariCompleter> Function(Pointer<KagariCompleter>)>('kagari_completer_retain');
  late final ctxActorData = library.lookupFunction<Pointer<Void> Function(Pointer<KagariNativeCtx>), Pointer<Void> Function(Pointer<KagariNativeCtx>)>('kagari_ctx_actor_data');
  late final ctxCallCallback = library.lookupFunction<Uint32 Function(Pointer<KagariNativeCtx>, KagariRoot, Pointer<KagariVal>, Size, Pointer<KagariVal>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariNativeCtx>, KagariRoot, Pointer<KagariVal>, int, Pointer<KagariVal>, Pointer<Pointer<KagariError>>)>('kagari_ctx_call_callback');
  late final ctxIsCancelled = library.lookupFunction<Bool Function(Pointer<KagariNativeCtx>), bool Function(Pointer<KagariNativeCtx>)>('kagari_ctx_is_cancelled');
  late final ctxRootRetain = library.lookupFunction<Uint32 Function(Pointer<KagariNativeCtx>, KagariRoot, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariNativeCtx>, KagariRoot, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>)>('kagari_ctx_root_retain');
  late final ctxSetError = library.lookupFunction<Uint32 Function(Pointer<KagariNativeCtx>, KagariSlice), int Function(Pointer<KagariNativeCtx>, KagariSlice)>('kagari_ctx_set_error');
  late final ctxStringCopy = library.lookupFunction<Uint32 Function(Pointer<KagariNativeCtx>, KagariRoot, Pointer<Pointer<KagariBytes>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariNativeCtx>, KagariRoot, Pointer<Pointer<KagariBytes>>, Pointer<Pointer<KagariError>>)>('kagari_ctx_string_copy');
  late final ctxStringNew = library.lookupFunction<Uint32 Function(Pointer<KagariNativeCtx>, KagariSlice, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariNativeCtx>, KagariSlice, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>)>('kagari_ctx_string_new');
  late final engineBuild = library.lookupFunction<Uint32 Function(Pointer<KagariEngineBuilder>, Pointer<Pointer<KagariEngine>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngineBuilder>, Pointer<Pointer<KagariEngine>>, Pointer<Pointer<KagariError>>)>('kagari_engine_build');
  late final engineBuilderAddModule = library.lookupFunction<Uint32 Function(Pointer<KagariEngineBuilder>, Pointer<KagariModuleBuilder>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngineBuilder>, Pointer<KagariModuleBuilder>, Pointer<Pointer<KagariError>>)>('kagari_engine_builder_add_module');
  late final engineBuilderEnableStd = library.lookupFunction<Uint32 Function(Pointer<KagariEngineBuilder>, Uint32, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngineBuilder>, int, Pointer<Pointer<KagariError>>)>('kagari_engine_builder_enable_std');
  late final engineBuilderFree = library.lookupFunction<Void Function(Pointer<KagariEngineBuilder>), void Function(Pointer<KagariEngineBuilder>)>('kagari_engine_builder_free');
  late final engineBuilderNew = library.lookupFunction<Pointer<KagariEngineBuilder> Function(), Pointer<KagariEngineBuilder> Function()>('kagari_engine_builder_new');
  late final engineBuilderRequirePatchSupport = library.lookupFunction<Uint32 Function(Pointer<KagariEngineBuilder>, Bool, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngineBuilder>, bool, Pointer<Pointer<KagariError>>)>('kagari_engine_builder_require_patch_support');
  late final engineBuilderSetJit = library.lookupFunction<Uint32 Function(Pointer<KagariEngineBuilder>, Uint32, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngineBuilder>, int, Pointer<Pointer<KagariError>>)>('kagari_engine_builder_set_jit');
  late final engineBuilderSetLimits = library.lookupFunction<Uint32 Function(Pointer<KagariEngineBuilder>, Pointer<KagariRuntimeLimits>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngineBuilder>, Pointer<KagariRuntimeLimits>, Pointer<Pointer<KagariError>>)>('kagari_engine_builder_set_limits');
  late final engineClone = library.lookupFunction<Pointer<KagariEngine> Function(Pointer<KagariEngine>), Pointer<KagariEngine> Function(Pointer<KagariEngine>)>('kagari_engine_clone');
  late final engineCompileFile = library.lookupFunction<Uint32 Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>)>('kagari_engine_compile_file');
  late final engineCompileSource = library.lookupFunction<Uint32 Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>)>('kagari_engine_compile_source');
  late final engineExportDeclarations = library.lookupFunction<Uint32 Function(Pointer<KagariEngine>, KagariSlice, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngine>, KagariSlice, Pointer<Pointer<KagariError>>)>('kagari_engine_export_declarations');
  late final engineFree = library.lookupFunction<Void Function(Pointer<KagariEngine>), void Function(Pointer<KagariEngine>)>('kagari_engine_free');
  late final engineLoadBytes = library.lookupFunction<Uint32 Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>)>('kagari_engine_load_bytes');
  late final engineLoadPackage = library.lookupFunction<Uint32 Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariSlice>, Size, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariEngine>, KagariSlice, Pointer<KagariSlice>, int, Pointer<KagariCancel>, Pointer<Pointer<KagariSharedProgram>>, Pointer<Pointer<KagariError>>)>('kagari_engine_load_package');
  late final errorBacktrace = library.lookupFunction<KagariSlice Function(Pointer<KagariError>), KagariSlice Function(Pointer<KagariError>)>('kagari_error_backtrace');
  late final errorCode = library.lookupFunction<KagariSlice Function(Pointer<KagariError>), KagariSlice Function(Pointer<KagariError>)>('kagari_error_code');
  late final errorConversionStage = library.lookupFunction<KagariSlice Function(Pointer<KagariError>), KagariSlice Function(Pointer<KagariError>)>('kagari_error_conversion_stage');
  late final errorFree = library.lookupFunction<Void Function(Pointer<KagariError>), void Function(Pointer<KagariError>)>('kagari_error_free');
  late final errorKind = library.lookupFunction<Uint32 Function(Pointer<KagariError>), int Function(Pointer<KagariError>)>('kagari_error_kind');
  late final errorLocation = library.lookupFunction<KagariSlice Function(Pointer<KagariError>), KagariSlice Function(Pointer<KagariError>)>('kagari_error_location');
  late final errorMessage = library.lookupFunction<KagariSlice Function(Pointer<KagariError>), KagariSlice Function(Pointer<KagariError>)>('kagari_error_message');
  late final funcFree = library.lookupFunction<Void Function(Pointer<KagariFunc>), void Function(Pointer<KagariFunc>)>('kagari_func_free');
  late final funcParamCount = library.lookupFunction<Size Function(Pointer<KagariFunc>), int Function(Pointer<KagariFunc>)>('kagari_func_param_count');
  late final funcParamType = library.lookupFunction<Uint32 Function(Pointer<KagariFunc>, Size), int Function(Pointer<KagariFunc>, int)>('kagari_func_param_type');
  late final funcReturnType = library.lookupFunction<Uint32 Function(Pointer<KagariFunc>), int Function(Pointer<KagariFunc>)>('kagari_func_return_type');
  late final hostTypeIdFree = library.lookupFunction<Void Function(Pointer<KagariHostTypeId>), void Function(Pointer<KagariHostTypeId>)>('kagari_host_type_id_free');
  late final moduleAddFn = library.lookupFunction<Uint32 Function(Pointer<KagariModuleBuilder>, Pointer<KagariFnDesc>, Pointer<NativeFunction<KagariHostFn>>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariModuleBuilder>, Pointer<KagariFnDesc>, Pointer<NativeFunction<KagariHostFn>>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>)>('kagari_module_add_fn');
  late final moduleAddHostMethod = library.lookupFunction<Uint32 Function(Pointer<KagariModuleBuilder>, Pointer<KagariHostMethodDesc>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariModuleBuilder>, Pointer<KagariHostMethodDesc>, Pointer<Pointer<KagariError>>)>('kagari_module_add_host_method');
  late final moduleAddHostType = library.lookupFunction<Uint32 Function(Pointer<KagariModuleBuilder>, Pointer<KagariHostTypeDesc>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariModuleBuilder>, Pointer<KagariHostTypeDesc>, Pointer<Pointer<KagariError>>)>('kagari_module_add_host_type');
  late final moduleAddPendingFn = library.lookupFunction<Uint32 Function(Pointer<KagariModuleBuilder>, Pointer<KagariFnDesc>, Pointer<NativeFunction<KagariAsyncHostFn>>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariModuleBuilder>, Pointer<KagariFnDesc>, Pointer<NativeFunction<KagariAsyncHostFn>>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>)>('kagari_module_add_pending_fn');
  late final moduleBuilderFree = library.lookupFunction<Void Function(Pointer<KagariModuleBuilder>), void Function(Pointer<KagariModuleBuilder>)>('kagari_module_builder_free');
  late final moduleBuilderNew = library.lookupFunction<Pointer<KagariModuleBuilder> Function(KagariSlice), Pointer<KagariModuleBuilder> Function(KagariSlice)>('kagari_module_builder_new');
  late final preparedUpdateFree = library.lookupFunction<Void Function(Pointer<KagariPreparedUpdate>), void Function(Pointer<KagariPreparedUpdate>)>('kagari_prepared_update_free');
  late final programBindFunc = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, KagariSlice, Uint32, Pointer<KagariSignatureDesc>, Pointer<Pointer<KagariFunc>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, KagariSlice, int, Pointer<KagariSignatureDesc>, Pointer<Pointer<KagariFunc>>, Pointer<Pointer<KagariError>>)>('kagari_program_bind_func');
  late final programBindHostType = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, KagariSlice, Pointer<Pointer<KagariHostTypeId>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, KagariSlice, Pointer<Pointer<KagariHostTypeId>>, Pointer<Pointer<KagariError>>)>('kagari_program_bind_host_type');
  late final programClone = library.lookupFunction<Pointer<KagariSharedProgram> Function(Pointer<KagariSharedProgram>), Pointer<KagariSharedProgram> Function(Pointer<KagariSharedProgram>)>('kagari_program_clone');
  late final programCreateRuntime = library.lookupFunction<Pointer<KagariRuntime> Function(Pointer<KagariSharedProgram>, Pointer<KagariRuntimeLimits>, Bool, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>), Pointer<KagariRuntime> Function(Pointer<KagariSharedProgram>, Pointer<KagariRuntimeLimits>, bool, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>)>('kagari_program_create_runtime');
  late final programFree = library.lookupFunction<Void Function(Pointer<KagariSharedProgram>), void Function(Pointer<KagariSharedProgram>)>('kagari_program_free');
  late final programPatchPredecessor = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, Pointer<Pointer<KagariBytes>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, Pointer<Pointer<KagariBytes>>, Pointer<Pointer<KagariError>>)>('kagari_program_patch_predecessor');
  late final programPreparePatch = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, KagariSlice, Pointer<KagariModuleIdentity>, Size, Pointer<KagariCancel>, Pointer<Pointer<KagariPreparedUpdate>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, KagariSlice, Pointer<KagariModuleIdentity>, int, Pointer<KagariCancel>, Pointer<Pointer<KagariPreparedUpdate>>, Pointer<Pointer<KagariError>>)>('kagari_program_prepare_patch');
  late final programPublish = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, Pointer<KagariPreparedUpdate>, Pointer<KagariCancel>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, Pointer<KagariPreparedUpdate>, Pointer<KagariCancel>, Pointer<Pointer<KagariError>>)>('kagari_program_publish');
  late final programReloadSource = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, KagariSlice, Pointer<KagariCancel>, Pointer<Pointer<KagariError>>)>('kagari_program_reload_source');
  late final programTryBindFunc = library.lookupFunction<Uint32 Function(Pointer<KagariSharedProgram>, KagariSlice, Uint32, Pointer<KagariSignatureDesc>, Pointer<Pointer<KagariFunc>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariSharedProgram>, KagariSlice, int, Pointer<KagariSignatureDesc>, Pointer<Pointer<KagariFunc>>, Pointer<Pointer<KagariError>>)>('kagari_program_try_bind_func');
  late final registeredHostFree = library.lookupFunction<Void Function(Pointer<KagariRegisteredHost>), void Function(Pointer<KagariRegisteredHost>)>('kagari_registered_host_free');
  late final rootClone = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariRoot, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, KagariRoot, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>)>('kagari_root_clone');
  late final rootDrop = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariRoot), int Function(Pointer<KagariRuntime>, KagariRoot)>('kagari_root_drop');
  late final runtimeCall = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariFunc>, Pointer<KagariVal>, Size, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariFunc>, Pointer<KagariVal>, int, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>)>('kagari_runtime_call');
  late final runtimeCallCallback = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariRoot, Pointer<KagariVal>, Size, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, KagariRoot, Pointer<KagariVal>, int, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>)>('kagari_runtime_call_callback');
  late final runtimeCallScoped = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariFunc>, Pointer<KagariHostTypeId>, Pointer<Void>, Pointer<KagariVal>, Size, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariFunc>, Pointer<KagariHostTypeId>, Pointer<Void>, Pointer<KagariVal>, int, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>)>('kagari_runtime_call_scoped');
  late final runtimeDriveReady = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<Uint32>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<Uint32>, Pointer<Pointer<KagariError>>)>('kagari_runtime_drive_ready');
  late final runtimeFree = library.lookupFunction<Void Function(Pointer<KagariRuntime>), void Function(Pointer<KagariRuntime>)>('kagari_runtime_free');
  late final runtimeRegisterHost = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariHostTypeId>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariRegisteredHost>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariHostTypeId>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariRegisteredHost>>, Pointer<Pointer<KagariError>>)>('kagari_runtime_register_host');
  late final runtimeRemoveHost = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariRegisteredHost>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariRegisteredHost>, Pointer<Pointer<KagariError>>)>('kagari_runtime_remove_host');
  late final runtimeRootHost = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariRegisteredHost>, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariRegisteredHost>, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>)>('kagari_runtime_root_host');
  late final runtimeRunEntry = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Bool>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariCancel>, Pointer<KagariVal>, Pointer<Bool>, Pointer<Pointer<KagariError>>)>('kagari_runtime_run_entry');
  late final runtimeSetActorData = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>)>('kagari_runtime_set_actor_data');
  late final runtimeSetWaker = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<NativeFunction<KagariWakeFn>>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<NativeFunction<KagariWakeFn>>, Pointer<Void>, Pointer<NativeFunction<KagariDropFn>>, Pointer<Pointer<KagariError>>)>('kagari_runtime_set_waker');
  late final runtimeSubmit = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariFunc>, Pointer<KagariVal>, Size, Pointer<KagariCancel>, Pointer<Pointer<KagariTask>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariFunc>, Pointer<KagariVal>, int, Pointer<KagariCancel>, Pointer<Pointer<KagariTask>>, Pointer<Pointer<KagariError>>)>('kagari_runtime_submit');
  late final stringCopy = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariRoot, Pointer<Pointer<KagariBytes>>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, KagariRoot, Pointer<Pointer<KagariBytes>>, Pointer<Pointer<KagariError>>)>('kagari_string_copy');
  late final stringNew = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariSlice, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, KagariSlice, Pointer<KagariRoot>, Pointer<Pointer<KagariError>>)>('kagari_string_new');
  late final structGetField = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, KagariRoot, KagariSlice, Pointer<KagariVal>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, KagariRoot, KagariSlice, Pointer<KagariVal>, Pointer<Pointer<KagariError>>)>('kagari_struct_get_field');
  late final taskCancel = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariTask>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariTask>, Pointer<Pointer<KagariError>>)>('kagari_task_cancel');
  late final taskFree = library.lookupFunction<Void Function(Pointer<KagariRuntime>, Pointer<KagariTask>), void Function(Pointer<KagariRuntime>, Pointer<KagariTask>)>('kagari_task_free');
  late final taskPoll = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariTask>, Pointer<Bool>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariTask>, Pointer<Bool>, Pointer<Pointer<KagariError>>)>('kagari_task_poll');
  late final taskTakeResult = library.lookupFunction<Uint32 Function(Pointer<KagariRuntime>, Pointer<KagariTask>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>), int Function(Pointer<KagariRuntime>, Pointer<KagariTask>, Pointer<KagariVal>, Pointer<Pointer<KagariError>>)>('kagari_task_take_result');
  void verifySymbols() {
    abiVersion;
    arrayWithSlice;
    bytesFree;
    bytesSlice;
    cancelClone;
    cancelFree;
    cancelIsCancelled;
    cancelNew;
    cancelTrigger;
    capabilities;
    completerCancel;
    completerReject;
    completerRelease;
    completerResolveBytes;
    completerResolveVal;
    completerRetain;
    ctxActorData;
    ctxCallCallback;
    ctxIsCancelled;
    ctxRootRetain;
    ctxSetError;
    ctxStringCopy;
    ctxStringNew;
    engineBuild;
    engineBuilderAddModule;
    engineBuilderEnableStd;
    engineBuilderFree;
    engineBuilderNew;
    engineBuilderRequirePatchSupport;
    engineBuilderSetJit;
    engineBuilderSetLimits;
    engineClone;
    engineCompileFile;
    engineCompileSource;
    engineExportDeclarations;
    engineFree;
    engineLoadBytes;
    engineLoadPackage;
    errorBacktrace;
    errorCode;
    errorConversionStage;
    errorFree;
    errorKind;
    errorLocation;
    errorMessage;
    funcFree;
    funcParamCount;
    funcParamType;
    funcReturnType;
    hostTypeIdFree;
    moduleAddFn;
    moduleAddHostMethod;
    moduleAddHostType;
    moduleAddPendingFn;
    moduleBuilderFree;
    moduleBuilderNew;
    preparedUpdateFree;
    programBindFunc;
    programBindHostType;
    programClone;
    programCreateRuntime;
    programFree;
    programPatchPredecessor;
    programPreparePatch;
    programPublish;
    programReloadSource;
    programTryBindFunc;
    registeredHostFree;
    rootClone;
    rootDrop;
    runtimeCall;
    runtimeCallCallback;
    runtimeCallScoped;
    runtimeDriveReady;
    runtimeFree;
    runtimeRegisterHost;
    runtimeRemoveHost;
    runtimeRootHost;
    runtimeRunEntry;
    runtimeSetActorData;
    runtimeSetWaker;
    runtimeSubmit;
    stringCopy;
    stringNew;
    structGetField;
    taskCancel;
    taskFree;
    taskPoll;
    taskTakeResult;
  }
}
