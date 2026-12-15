package dev.istmo.runtime

import android.content.Intent
import java.io.ByteArrayOutputStream

/**
 * Publishes the URLs the system asks the app to open (`ACTION_VIEW`
 * intents: a custom scheme declared with `[[app.url_scheme]]`, an app
 * link) as `istmo_plugins::DeepLink`s on the `istmo.deeplinks` queue,
 * buffered until Rust subscribes.
 *
 * [IstmoGameActivity] and [IstmoNativeActivity] call [publish] with the
 * intent that created them and with every intent `onNewIntent` delivers.
 * An app with its own activity does the same.
 *
 * `content:` and `file:` URIs are documents (`[[app.document_type]]`),
 * not links, and are left to the documents queue.
 */
object IstmoDeepLinks {
    /** Mirrors `istmo_plugins::DEEPLINKS_CHANNEL`. */
    const val DEEPLINKS_CHANNEL = "istmo.deeplinks"

    /** Mirrors `istmo_plugins::DEFAULT_DEEPLINKS_CAPACITY`. */
    const val DEEPLINKS_CAPACITY = 16

    /** `DeepLink::source` of links that came in an intent. */
    const val SOURCE_INTENT = "intent"

    /** Publishes the link [intent] carries, if it is a link. */
    @JvmStatic
    fun publish(intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val uri = intent.data ?: return
        val scheme = uri.scheme?.lowercase() ?: return
        if (scheme == "content" || scheme == "file") return
        IstmoRuntime.publishEarlyQueue(
            DEEPLINKS_CHANNEL,
            DEEPLINKS_CAPACITY,
            encode(uri.toString(), SOURCE_INTENT, System.currentTimeMillis()),
        )
    }

    /**
     * `istmo_plugins::DeepLink { uri, source, received_at_ms }` in its wire
     * layout (bincode 2 `standard()`): a string, an optional string, an
     * optional varint `u64`.
     */
    @JvmStatic
    fun encode(uri: String, source: String?, receivedAtMs: Long?): ByteArray {
        val out = ByteArrayOutputStream()
        Bincode.writeString(out, uri)
        Bincode.writeOption(out, source) { sink, s -> Bincode.writeString(sink, s) }
        Bincode.writeOption(out, receivedAtMs) { sink, ms -> Bincode.writeVarintU64(sink, ms) }
        return out.toByteArray()
    }
}
