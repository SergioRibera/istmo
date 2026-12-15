package dev.istmo.plugins.vpn.tunnel

/**
 * `VpnService.protect` for Rust code that cannot await (`ProtectHandle`):
 * Rust calls [protect] through JNI on its own thread, without the istmo
 * runtime in between.
 *
 * [bind] hands this class to the native library; [IstmoVpnService] calls
 * it once the runtime (and so the library) is loaded, before the handler
 * starts. Resolving the class here, on a thread the app's class loader
 * runs, spares Rust a `FindClass` on its native threads, which would only
 * see system classes.
 */
object IstmoVpnProtector {
    /** The socket is protected. */
    private const val PROTECTED = 0

    /** No [IstmoVpnService] runs. */
    private const val NOT_RUNNING = 1

    /** `VpnService.protect` answered `false`. */
    private const val REFUSED = 2

    @Volatile
    private var bound = false

    /**
     * Bind the JNI entry point once. A library without it (built from
     * another istmo version) leaves `ProtectHandle` unavailable; Rust then
     * reports it as not bound.
     */
    fun bind() {
        if (bound) return
        try {
            nativeBind()
            bound = true
        } catch (e: UnsatisfiedLinkError) {
            // `TunnelClient::protect_handle` answers `NotBound`.
        } catch (e: IllegalStateException) {
            // Same: the native side could not resolve this class.
        }
    }

    /** Called by Rust through JNI, on any thread. */
    @JvmStatic
    fun protect(fd: Int): Int {
        val service = IstmoVpnService.current ?: return NOT_RUNNING
        return if (service.protect(fd)) PROTECTED else REFUSED
    }

    @JvmStatic
    private external fun nativeBind()
}
