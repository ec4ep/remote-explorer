package vn.cpfs.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentConfTest {
    private val state = "/data/user/0/vn.cpfs.app/files/state"

    @Test
    fun theTemplateNamesThePhonesOwnPlaces() {
        val text = AgentConf.template(state)
        assertEquals("android", AgentConf.value(text, "kind"))
        assertEquals(state, AgentConf.value(text, "state_dir"))
        assertEquals(AgentConf.TRASH, AgentConf.value(text, "home_trash"))
        assertEquals("/storage/emulated/0/CPFS", AgentConf.value(text, "item_root"))
        // What only the root knows is left empty, so a save fails until it is filled.
        assertNull(AgentConf.value(text, "depot_host"))
        assertNull(AgentConf.value(text, "root"))
    }

    @Test
    fun aPastedConfigurationCannotMoveTheStateOrChangeTheKind() {
        val pasted = """
            kind = windows
            state_dir = C:\Users\me\state
            depot_host = depot.example.org
            # state_dir = /elsewhere
            item_root = /storage/emulated/0/Music

        """.trimIndent()
        val text = AgentConf.withLocal(pasted, state)
        assertEquals("android", AgentConf.value(text, "kind"))
        assertEquals(state, AgentConf.value(text, "state_dir"))
        assertEquals(1, text.lines().count { it.startsWith("state_dir") })
        assertEquals(1, text.lines().count { it.startsWith("kind") })
        assertEquals("depot.example.org", AgentConf.value(text, "depot_host"))
        assertTrue("comments stay", text.contains("# state_dir = /elsewhere"))
        assertTrue(text.endsWith("Music\n"))
    }

    @Test
    fun valuesAreReadByKeyNotByPrefix() {
        val text = "item = A\nitem_root = /x\n  root=  K  \n"
        assertEquals("A", AgentConf.value(text, "item"))
        assertEquals("/x", AgentConf.value(text, "item_root"))
        assertEquals("K", AgentConf.value(text, "root"))
        assertNull(AgentConf.value(text, "proxy"))
    }

    @Test
    fun logLinesKeepTheirLevel() {
        val lines = AgentConf.logLines("I started\nE round error=net.io\n\nI ui: ok")
        assertEquals(3, lines.size)
        assertEquals(false to "started", lines[0])
        assertEquals(true to "round error=net.io", lines[1])
        assertFalse(lines[2].first)
    }
}
