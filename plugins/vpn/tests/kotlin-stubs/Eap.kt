@file:Suppress("UNUSED_PARAMETER", "unused")

package android.net.eap

class EapSessionConfig {
    class Builder {
        fun setEapIdentity(eapIdentity: ByteArray): Builder = this
        fun setEapMsChapV2Config(username: String, password: String): Builder = this
        fun build(): EapSessionConfig = EapSessionConfig()
    }
}
