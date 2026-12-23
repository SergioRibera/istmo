package dev.istmo.plugins.notifications.push

/**
 * The push payload convention, version 1: the port of
 * `src/push/payload.rs` (keep the two in step; `istmo-push-sender`
 * writes these keys).
 */
internal object PushPayloadKeys {
    const val PREFIX = "istmo."
    const val ID = "istmo.id"
    const val TITLE = "istmo.title"
    const val SUBTITLE = "istmo.subtitle"
    const val BODY = "istmo.body"
    const val CHANNEL = "istmo.channel"
    const val GROUP = "istmo.group"
    const val URL = "istmo.url"
    const val USER_DATA = "istmo.ud"
    const val VISIBILITY = "istmo.vis"
    const val SILENT = "istmo.silent"
}

/** A payload read with the rules of `PushPayload::parse`. */
internal class ParsedPush(
    val notificationId: String?,
    val alert: PushAlert?,
    val userData: String?,
    val data: List<PushEntry>,
) {
    fun message(provider: PushProvider, shown: Boolean, whileClosed: Boolean, receivedMs: Long) =
        PushMessage(provider, notificationId, alert, shown, userData, data, whileClosed, receivedMs)

    companion object {
        private val ID = Regex("^[A-Za-z0-9._:-]{1,64}$")
        private val KNOWN = setOf(
            PushPayloadKeys.ID, PushPayloadKeys.TITLE, PushPayloadKeys.SUBTITLE, PushPayloadKeys.BODY, PushPayloadKeys.CHANNEL,
            PushPayloadKeys.GROUP, PushPayloadKeys.URL, PushPayloadKeys.USER_DATA, PushPayloadKeys.VISIBILITY, PushPayloadKeys.SILENT,
        )

        fun isId(value: String): Boolean = ID.matches(value)

        fun parse(map: Map<String, String>): ParsedPush {
            fun field(key: String): String? = map[key]?.takeIf { it.isNotEmpty() }
            val data = map.entries
                .filter { (k, _) -> k !in KNOWN && !k.startsWith(PushPayloadKeys.PREFIX) }
                .map { (k, v) -> PushEntry(k, v) }
                .sortedBy { it.key }
            val title = field(PushPayloadKeys.TITLE)?.takeIf { it.isNotBlank() }
            val alert = title?.let {
                PushAlert(
                    title = it,
                    subtitle = field(PushPayloadKeys.SUBTITLE),
                    body = field(PushPayloadKeys.BODY),
                    channel = field(PushPayloadKeys.CHANNEL),
                    group = field(PushPayloadKeys.GROUP),
                    url = field(PushPayloadKeys.URL),
                    visibility = when (field(PushPayloadKeys.VISIBILITY)) {
                        "public" -> PushVisibility.Public
                        "secret" -> PushVisibility.Secret
                        else -> PushVisibility.Private
                    },
                    silent = field(PushPayloadKeys.SILENT) == "1",
                )
            }
            return ParsedPush(field(PushPayloadKeys.ID)?.takeIf(::isId), alert, field(PushPayloadKeys.USER_DATA), data)
        }
    }
}
