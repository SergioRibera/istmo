@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client.time

import java.time.Instant

class TimeRangeFilter(
    val startTime: Instant? = null,
    val endTime: Instant? = null,
) {
    companion object {
        fun between(startTime: Instant, endTime: Instant): TimeRangeFilter = TimeRangeFilter(startTime, endTime)
        fun after(startTime: Instant): TimeRangeFilter = TimeRangeFilter(startTime, null)
    }
}
