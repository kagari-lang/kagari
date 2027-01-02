package kagari

import kotlin.test.Test
import kotlin.test.assertEquals

internal actual val testRoot: String get() = buildRoot

class ProfileTest {
    @Test fun selectedLibrary() {
        val expected = if (System.getProperty("kagari.profile") == "minimal") 0 else 15
        assertEquals(expected, KagariEngine.capabilities)
    }
}

// Inspect the actual owner rather than counting Kotlin wrappers around it.
internal actual fun liveReferences(): Int {
    val java = runCatching { Class.forName("dev.kagari.Userdata") }.getOrNull()
    if (java != null) return java.getDeclaredMethod("liveCount").apply { isAccessible = true }.invoke(null) as Int
    val refs = Class.forName("kagari.References")
    return refs.getDeclaredMethod("count").invoke(refs.getField("INSTANCE").get(null)) as Int
}
