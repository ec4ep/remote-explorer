package vn.cpfs.app

/** The agent's configuration (`key = value` lines, D45) as the app keeps it. */
object AgentConf {
    /** Shared storage of the phone's owner; the sync folders and the app's trash live there. */
    const val STORAGE = "/storage/emulated/0"

    /** The app's trash (ADR-007 §1, D14): on the same volume as the sync folders. */
    const val TRASH = "$STORAGE/.cpfs-trash"

    /** A first configuration: the lines only the root knows are left for the user to fill. */
    fun template(stateDir: String): String =
        listOf(
            "kind = android",
            "state_dir = $stateDir",
            "depot_host = ",
            "depot_key = ",
            "root = ",
            "item = ",
            "item_root = $STORAGE/CPFS",
            "home_trash = $TRASH",
        ).joinToString("\n", postfix = "\n")

    /**
     * [text] with this phone's own lines: `kind` and `state_dir` are always the app's, so a
     * configuration written on another machine cannot point the agent elsewhere.
     */
    fun withLocal(text: String, stateDir: String): String {
        val own = mapOf("kind" to "android", "state_dir" to stateDir)
        val lines = text.lines().filter { key(it) !in own.keys }.dropLastWhile { it.isBlank() }
        val head = own.map { (k, v) -> "$k = $v" }
        return (head + lines).joinToString("\n", postfix = "\n")
    }

    /** The value of [name], or null when the text does not set it. */
    fun value(text: String, name: String): String? =
        text.lines().firstOrNull { key(it) == name }?.substringAfter('=')?.trim()?.ifEmpty { null }

    private fun key(line: String): String? {
        val trimmed = line.trim()
        if (trimmed.startsWith("#") || !trimmed.contains('=')) return null
        return trimmed.substringBefore('=').trim()
    }

    /** The log lines of [Native.logs], split by level; empty lines dropped. */
    fun logLines(text: String): List<Pair<Boolean, String>> =
        text.lines().filter { it.isNotBlank() }.map { line ->
            when {
                line.startsWith("E ") -> true to line.removePrefix("E ")
                else -> false to line.removePrefix("I ")
            }
        }
}
