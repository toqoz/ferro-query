package whit.query

/** The opaque token contains the Rust cursor and filter. Offsets are native pixels. */
data class QueryPosition(val token: String, val offset: Int, val layout: String) {
    fun offsetIn(layout: String, exact: Boolean): Int =
        if (exact && this.layout == layout) offset.coerceAtLeast(0) else 0
}

/**
 * Bridge from the current list to its live handle. Capture and release are
 * serialized, and Rust validates the revision and row index under its lock.
 * One access per list, including across lifecycle-driven collection restarts.
 */
class PositionAccess {
    private var session: ULong? = null
    private var read: ((ULong, Int) -> String?)? = null

    @Synchronized
    fun attach(session: ULong, read: (ULong, Int) -> String?) {
        this.session = session
        this.read = read
    }

    @Synchronized
    fun detach(session: ULong) {
        if (this.session == session) {
            this.session = null
            read = null
        }
    }

    @Synchronized
    fun capture(session: ULong, revision: ULong, index: Int): String? =
        if (this.session == session && index >= 0) read?.invoke(revision, index) else null
}
