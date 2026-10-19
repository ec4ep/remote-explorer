package vn.cpfs.app

/**
 * The agent, in `libcpfs_core_ffi.so` (crates/core-ffi, D57). Every call may throw a
 * [RuntimeException] whose message says what went wrong; none shows a file's content.
 */
object Native {
    init {
        System.loadLibrary("cpfs_core_ffi")
    }

    /** This device's key lines (`key <hex>`, `device <id>`), from a text naming `state_dir`. */
    @JvmStatic
    external fun showKey(config: String): String

    /** Checks the configuration; throws what is wrong with it. */
    @JvmStatic
    external fun check(config: String): String

    /**
     * Where the UI of the agent in this process listens, with its access token; throws while
     * it does not (the port changes at each start).
     */
    @JvmStatic
    external fun uiAddress(config: String): String

    /** Marks the item's folder for the item when it is not yet; another item's is refused. */
    @JvmStatic
    external fun markRoot(config: String): String

    /**
     * Runs the agent on this thread: [rounds] sync rounds, or until [stop] when 0; with the
     * local UI when [ui]. Returns "done", "stopped", or "busy" when a run is going on already.
     */
    @JvmStatic
    external fun run(config: String, rounds: Int, ui: Boolean): String

    /** Asks the running agent, if any, to stop. */
    @JvmStatic
    external fun stop()

    /** The agent's log lines since the last call, each starting with "I " or "E ". */
    @JvmStatic
    external fun logs(): String
}
