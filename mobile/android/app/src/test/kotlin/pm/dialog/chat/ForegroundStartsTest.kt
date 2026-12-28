package pm.dialog.chat

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ForegroundStartsTest {
    private val starts = ForegroundStarts()

    @Test
    fun `a service that is up stops right away`() {
        assertTrue(starts.stop())
        assertFalse(starts.arrived(starts.next()))
        assertTrue(starts.stop())
    }

    @Test
    fun `a stop waits for the start on its way`() {
        val n = starts.next()
        assertFalse(starts.stop())
        assertTrue(starts.arrived(n))
        assertTrue(starts.stop())
    }

    @Test
    fun `a start after the stop keeps the service`() {
        val first = starts.next()
        assertFalse(starts.stop())
        val second = starts.next()
        assertFalse(starts.arrived(first))
        assertFalse(starts.arrived(second))
    }

    @Test
    fun `a stop waits for the last of several starts`() {
        val first = starts.next()
        val second = starts.next()
        assertFalse(starts.arrived(first))
        assertFalse(starts.stop())
        assertTrue(starts.arrived(second))
    }

    @Test
    fun `a refused start holds nothing back`() {
        starts.refused(starts.next())
        assertTrue(starts.stop())
    }

    @Test
    fun `a start that never arrived is forgotten with the next`() {
        starts.next()
        assertFalse(starts.stop())
        assertFalse(starts.arrived(starts.next()))
        assertTrue(starts.stop())
    }
}
