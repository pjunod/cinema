package tv.plurx.app.librarychannels

import org.junit.Assert.assertEquals
import org.junit.Test

class LibraryChannelMessageTest {
    @Test fun oneScheduledChannelIsNotCountedAsSeveral() {
        assertEquals("1 scheduled channel · guide times come from the server", scheduledChannels(1))
        assertEquals("2 scheduled channels · guide times come from the server", scheduledChannels(2))
    }
}
