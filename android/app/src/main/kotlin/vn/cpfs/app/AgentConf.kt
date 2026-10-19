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
     * [text] with this phone's own lines: `kind`, `state_dir` and `home_trash` are always the
     * app's, so a configuration written on another machine cannot point the agent, or the
     * trash it empties, elsewhere (D58).
     */
    fun withLocal(text: String, stateDir: String): String {
        val own = mapOf("kind" to "android", "state_dir" to stateDir, "home_trash" to TRASH)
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

    /** An operation id of the agent's API: 32 hex digits. */
    fun isOpId(text: String): Boolean = text.length == 32 && text.all { it in "0123456789abcdef" }

    /**
     * A name another device sent for a file: one path component, no control character and no
     * direction mark that could make it read as another name (security review of D58, L8).
     */
    fun isFileName(name: String): Boolean =
        name.isNotBlank() && name.length <= 255 && name != "." && name != ".." &&
            name.none { it == '/' || it.isISOControl() || it in BIDI }

    private val BIDI = ('\u202A'..'\u202E') + ('\u2066'..'\u2069') + listOf('\u200E', '\u200F')

    /** `http://127.0.0.1:<port>` of the UI's address, or null when it is not the agent's. */
    fun origin(address: String): String? {
        val origin = address.substringBefore('#').removeSuffix("/")
        val port = origin.removePrefix("http://127.0.0.1:")
        return origin.takeIf { port != origin && port.toIntOrNull() in 1..65535 }
    }

    /** The access token in the UI's address (`#token=`). */
    fun token(address: String): String? =
        address.substringAfter("#token=", "").takeIf { it.isNotEmpty() && it.all(Char::isLetterOrDigit) }

    /** The log lines of [Native.logs], split by level; empty lines dropped. */
    fun logLines(text: String): List<Pair<Boolean, String>> =
        text.lines().filter { it.isNotBlank() }.map { line ->
            when {
                line.startsWith("E ") -> true to line.removePrefix("E ")
                else -> false to line.removePrefix("I ")
            }
        }
}
