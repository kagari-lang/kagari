#include <jni.h>
#include <string.h>
#include <kagari.h>

_Static_assert(sizeof(void *) == 8 && sizeof(KagariVal) == 24 && sizeof(KagariRoot) == 16 &&
               sizeof(KagariSlice) == 16 && sizeof(KagariFnDesc) == 64 && sizeof(KagariFieldDesc) == 56 &&
               sizeof(KagariHostMethodDesc) == 72 && sizeof(KagariHostTypeDesc) == 32 &&
               sizeof(KagariSignatureDesc) == 24 && sizeof(KagariModuleIdentity) == 32, "Kagari ABI mismatch");

static JavaVM *vm;
static jclass bridge;
static jmethodID callback;

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *java, void *reserved) {
    JNIEnv *env;
    vm = java;
    if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) return JNI_ERR;
    jclass local = (*env)->FindClass(env, "kagari/C");
    if (!local) return JNI_ERR;
    callback = (*env)->GetStaticMethodID(env, local, "callback", "(IIJJJJJ)I");
    if (!callback) return JNI_ERR;
    bridge = (*env)->NewGlobalRef(env, local);
    return bridge ? JNI_VERSION_1_6 : JNI_ERR;
}

// Wake and final release may run on a thread not created by the VM.
static KagariStatus dispatch(int op, int slot, const void *p, uintptr_t b, uintptr_t c, uintptr_t d, uintptr_t e) {
    JNIEnv *env;
    jint status = (*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6);
    if (status == JNI_EDETACHED) {
#ifdef __ANDROID__
        if ((*vm)->AttachCurrentThread(vm, &env, NULL) != JNI_OK) return KAGARI_ERR_HOST_CALLBACK;
#else
        if ((*vm)->AttachCurrentThread(vm, (void **)&env, NULL) != JNI_OK) return KAGARI_ERR_HOST_CALLBACK;
#endif
    } else if (status != JNI_OK) return KAGARI_ERR_HOST_CALLBACK;
    jint result = (*env)->CallStaticIntMethod(env, bridge, callback, op, slot, (jlong)(uintptr_t)p,
                                               (jlong)b, (jlong)c, (jlong)d, (jlong)e);
    if ((*env)->ExceptionCheck(env)) {
        (*env)->ExceptionClear(env);
        result = KAGARI_ERR_HOST_CALLBACK;
    }
    if (status == JNI_EDETACHED) (*vm)->DetachCurrentThread(vm);
    return result;
}

static void kg_drop(void *p) { dispatch(0, 0, p, 0, 0, 0, 0); }
static void kg_wake(void *p) { dispatch(1, 0, p, 0, 0, 0, 0); }
static KagariStatus kg_invoke(void *p, KagariNativeCtx *ctx, const KagariVal *args, size_t n, KagariVal *out, KagariError **err) {
    return dispatch(2, 0, p, (uintptr_t)ctx, (uintptr_t)args, n, (uintptr_t)out);
}
static KagariStatus kg_pending(void *p, const KagariVal *args, size_t n, const KagariCancel *token, KagariCompleter *done, KagariError **err) {
    return dispatch(3, 0, p, (uintptr_t)args, n, (uintptr_t)token, (uintptr_t)done);
}
static KagariStatus kg_visit(void *p, const void *read, void *write, size_t n) {
    return dispatch(4, 0, p, (uintptr_t)(write ? write : read), n, 0, 0);
}
static void kg_commit(void *p, void *change) { dispatch(8, 0, p, (uintptr_t)change, 0, 0, 0); }
#define MEMBER(i) \
    static KagariStatus get_##i(const void *p, KagariVal *out) { \
        return dispatch(5, i, p, (uintptr_t)out, 0, 0, 0); \
    } \
    static KagariStatus prepare_##i(const void *p, KagariVal value, void **out) { \
        return dispatch(6, i, p, (uintptr_t)&value, (uintptr_t)out, 0, 0); \
    } \
    static KagariStatus method_##i(void *p, const KagariVal *args, size_t n, KagariVal *out) { \
        return dispatch(7, i, p, (uintptr_t)args, n, (uintptr_t)out, 0); \
    }

JNIEXPORT jlong JNICALL Java_kagari_C_alloc(JNIEnv *env, jobject self, jlong n) {
    return (jlong)(uintptr_t)calloc(1, (size_t)n);
}
JNIEXPORT void JNICALL Java_kagari_C_free(JNIEnv *env, jobject self, jlong p) { free((void *)(uintptr_t)p); }
JNIEXPORT jlong JNICALL Java_kagari_C_get(JNIEnv *env, jobject self, jlong p, jint width) {
    jlong bits = 0;
    memcpy(&bits, (const void *)(uintptr_t)p, width);
    return bits;
}
JNIEXPORT void JNICALL Java_kagari_C_put(JNIEnv *env, jobject self, jlong p, jint width, jlong bits) {
    memcpy((void *)(uintptr_t)p, &bits, width);
}
JNIEXPORT void JNICALL Java_kagari_C_copyIn(JNIEnv *env, jobject self, jlong p, jbyteArray bytes) {
    (*env)->GetByteArrayRegion(env, bytes, 0, (*env)->GetArrayLength(env, bytes), (jbyte *)(uintptr_t)p);
}
JNIEXPORT void JNICALL Java_kagari_C_copyOut(JNIEnv *env, jobject self, jlong p, jbyteArray bytes) {
    (*env)->SetByteArrayRegion(env, bytes, 0, (*env)->GetArrayLength(env, bytes), (const jbyte *)(uintptr_t)p);
}
