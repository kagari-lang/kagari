@file:OptIn(kotlinx.cinterop.ExperimentalForeignApi::class)
package kagari

import kagari.capi.KAGARI_CAPI_ABI_VERSION
import kagari.capi.KagariFieldDesc
import kagari.capi.KagariFnDesc
import kagari.capi.KagariHostMethodDesc
import kagari.capi.KagariHostTypeDesc
import kagari.capi.KagariModuleIdentity
import kagari.capi.KagariPayload
import kagari.capi.KagariRoot as CRoot
import kagari.capi.KagariRuntimeLimits
import kagari.capi.KagariSignatureDesc
import kagari.capi.KagariSlice
import kagari.capi.KagariVal
import kotlinx.cinterop.sizeOf
import kotlinx.cinterop.toKString
import platform.posix.getenv
import kotlin.test.Test
import kotlin.test.assertEquals

internal actual val testRoot: String get() = getenv("KAGARI_TEST_ROOT")?.toKString() ?: buildRoot

internal actual fun liveReferences() = References.count()

class NativeTest {
    @Test fun headerAndStaticArchiveAgree() {
        assertEquals(KAGARI_CAPI_ABI_VERSION, KagariEngine.abiVersion)
        assertEquals(listOf(16L, 16L, 16L, 24L, 16L, 24L, 64L, 72L, 56L, 32L, 32L),
            listOf(sizeOf<CRoot>(), sizeOf<KagariSlice>(), sizeOf<KagariPayload>(), sizeOf<KagariVal>(),
                sizeOf<KagariRuntimeLimits>(), sizeOf<KagariSignatureDesc>(), sizeOf<KagariFnDesc>(),
                sizeOf<KagariHostMethodDesc>(), sizeOf<KagariFieldDesc>(), sizeOf<KagariHostTypeDesc>(),
                sizeOf<KagariModuleIdentity>()))
    }

    @Test fun stableRefsTransferAndRollback() = contract {
        val e = own(KagariEngine.build {
            module("game") {
                fn("decorate", listOf(KagariType.String), KagariType.String) { _, args -> args.root(0) }
            }
        })
        assertEquals(1, liveReferences())
        val p = own(e.loadBytes(fixture("provider.kbc")))
        val a = own(p.createRuntime(actorData = Any()))
        e.close()
        p.close()
        assertEquals(2, liveReferences())
        a.setActorData(Any())
        assertEquals(2, liveReferences())
        a.setActorData(null)
        assertEquals(1, liveReferences())
        a.close()
        assertEquals(0, liveReferences())
        rejected(KagariException.Kind.CONFIG) {
            KagariEngine.build {
                module("game") { repeat(2) { fn("dup", emptyList(), KagariType.I32) { _, _ -> 42 } } }
            }
        }
        assertEquals(0, liveReferences())
    }
}
