package tv.plurx.app.player

import androidx.media3.exoplayer.audio.AudioSink
import java.lang.reflect.Modifier
import java.lang.reflect.Proxy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * On a Ugoos AM9 Pro (2026-12-20) the untunnelled fallback never ran: the
 * app was never told a sound track had opened. The wrapper around Media3's
 * sink listener was `object : AudioSink.Listener by listener`, and Kotlin's
 * delegation forwards only abstract members. Media3 declares eight of this
 * interface's twelve as Java default methods; the compiled wrapper had four.
 */
class SinkListenerForwardingTest {
    private fun sample(type: Class<*>): Any = when (type) {
        Int::class.javaPrimitiveType -> 0
        Long::class.javaPrimitiveType -> 0L
        Boolean::class.javaPrimitiveType -> false
        Exception::class.java -> IllegalStateException("sample")
        AudioSink.AudioTrackConfig::class.java -> AudioSink.AudioTrackConfig(2, 48_000, 12, false, false, 0)
        else -> error("no sample value for $type: add one, the interface has a new argument type")
    }

    @Test
    fun everyNoticeOfTheSinkReachesTheListenerItWraps() {
        val seen = mutableListOf<String>()
        val listener = Proxy.newProxyInstance(
            AudioSink.Listener::class.java.classLoader,
            arrayOf(AudioSink.Listener::class.java),
        ) { _, method, _ -> seen += method.name; null } as AudioSink.Listener
        var released = 0
        val wrapper = forwardingSinkListener(listener) {
            assertFalse("the provider hears of a released track first", "onAudioTrackReleased" in seen)
            released++
        }
        // Read from the interface, so a notice a later Media3 adds fails here
        // until the wrapper forwards it.
        val notices = AudioSink.Listener::class.java.methods.filterNot { Modifier.isStatic(it.modifiers) }
        assertTrue("the interface is the one this was written against", notices.size >= 12)
        for (notice in notices) {
            assertEquals(
                "${notice.name} is answered by the wrapper, not by the interface's empty default",
                wrapper.javaClass,
                wrapper.javaClass.getMethod(notice.name, *notice.parameterTypes).declaringClass,
            )
            notice.invoke(wrapper, *notice.parameterTypes.map(::sample).toTypedArray())
        }
        assertEquals(notices.map { it.name }.sorted(), seen.sorted())
        assertEquals(1, released)
    }

    @Test
    fun theSinkIsGivenTheWrapperAndNothingDelegatesThisListener() {
        val source = java.io.File("src/main/java/tv/plurx/app/player/PreparedFrameRenderersFactory.kt").readText()
        assertTrue(source.contains("super.setListener(forwardingSinkListener(listener, released = outputProvider::released))"))
        val code = source.lineSequence().filterNot { it.trim().startsWith("*") || it.trim().startsWith("//") }.joinToString("\n")
        assertFalse(code.contains("AudioSink.Listener by"))
    }
}
