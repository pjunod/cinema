package tv.plurx.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PassthroughRefusalsTest {
    private val hdmi = SoundOutputKey(setOf(9), setOf(AudioSinkEncoding.E_AC3, AudioSinkEncoding.DOLBY_TRUEHD))
    private val claims = audioSinkClaims(
        decoders = setOf("audio/eac3"), sinkEncodings = hdmi.encodings, pcmChannels = 8,
    )

    private fun List<AudioSinkClaim>.codecs() = map { it.codec }

    @Test
    fun aRefusedBitstreamIsNotClaimedEvenAsDecodable() {
        val refusals = PassthroughRefusals()
        assertTrue("eac3" in claims.codecs())
        assertTrue(refusals.refuse(hdmi, "eac3"))
        val left = refusals.remaining(hdmi, claims).codecs()
        assertFalse("eac3" in left)
        assertEquals(claims.codecs() - "eac3", left)
    }

    @Test
    fun aRefusalIsNewOnlyOnceForAnOutput() {
        val refusals = PassthroughRefusals()
        assertTrue(refusals.refuse(hdmi, "truehd"))
        assertFalse(refusals.refuse(hdmi, "truehd"))
        assertTrue(refusals.refuse(hdmi, "eac3"))
    }

    /** One bad moment must not cost the format for as long as the app runs. */
    @Test
    fun aRefusedFormatIsTriedAgainLater() {
        var now = 0L
        val refusals = PassthroughRefusals { now }
        refusals.refuse(hdmi, "eac3")
        now = PassthroughRefusals.STANDS_MS - 1
        refusals.forgetOld()
        assertFalse("eac3" in refusals.remaining(hdmi, claims).codecs())
        now = PassthroughRefusals.STANDS_MS
        // Not by the clock alone: a film that is playing keeps its claim.
        assertFalse("eac3" in refusals.remaining(hdmi, claims).codecs())
        refusals.forgetOld()
        assertEquals(claims, refusals.remaining(hdmi, claims))
        assertTrue(refusals.refuse(hdmi, "eac3"))
        assertFalse("eac3" in refusals.remaining(hdmi, claims).codecs())
    }

    @Test
    fun anotherOutputIsAskedAgain() {
        val refusals = PassthroughRefusals()
        refusals.refuse(hdmi, "eac3")
        val receiver = hdmi.copy(encodings = hdmi.encodings + AudioSinkEncoding.AC3)
        assertEquals(claims, refusals.remaining(receiver, claims))
        assertEquals(claims, refusals.remaining(hdmi.copy(deviceTypes = setOf(8)), claims))
        // The refusals of one output say nothing about the next.
        assertTrue(refusals.refuse(receiver, "truehd"))
        assertTrue("eac3" in refusals.remaining(receiver, claims).codecs())
    }

    @Test
    fun anOutputThatDropsAndReturnsUnchangedKeepsItsRefusal() {
        // A display mode switch takes HDMI away and brings the same sink back.
        val refusals = PassthroughRefusals()
        refusals.refuse(hdmi, "eac3")
        assertEquals(claims, refusals.remaining(SoundOutputKey(emptySet(), emptySet()), claims))
        assertFalse("eac3" in refusals.remaining(hdmi.copy(), claims).codecs())
    }

    @Test
    fun onlyBitstreamsNameACodec() {
        assertEquals("eac3", passthroughCodec("audio/eac3-joc"))
        assertEquals("dts", passthroughCodec("audio/vnd.dts.hd"))
        assertEquals("truehd", passthroughCodec("audio/true-hd"))
        assertNull(passthroughCodec("audio/raw"))
        assertNull(passthroughCodec(null))
    }
}
