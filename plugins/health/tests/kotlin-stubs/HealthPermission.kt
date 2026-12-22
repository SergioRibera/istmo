@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client.permission

import androidx.health.connect.client.records.Record
import kotlin.reflect.KClass

class HealthPermission private constructor() {
    companion object {
        const val PERMISSION_READ_HEALTH_DATA_IN_BACKGROUND: String =
            "android.permission.health.READ_HEALTH_DATA_IN_BACKGROUND"
        const val PERMISSION_READ_HEALTH_DATA_HISTORY: String = "android.permission.health.READ_HEALTH_DATA_HISTORY"

        fun getReadPermission(recordType: KClass<out Record>): String = ""
        fun getWritePermission(recordType: KClass<out Record>): String = ""
    }
}
