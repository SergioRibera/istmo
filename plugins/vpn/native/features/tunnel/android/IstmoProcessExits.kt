package dev.istmo.plugins.vpn.tunnel

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build

/** What `Tunnel.process_exits` reads: the app's own recorded process exits. */
internal object IstmoProcessExits {

    private const val MAX = 16

    fun read(context: Context): List<ProcessExit> {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return emptyList()
        val activities = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
            ?: return emptyList()
        val infos = try {
            activities.getHistoricalProcessExitReasons(context.packageName, 0, MAX)
        } catch (_: RuntimeException) {
            return emptyList()
        }
        return infos.map { info ->
            ProcessExit(
                timestampMs = info.timestamp.coerceAtLeast(0L).toULong(),
                process = info.processName ?: "",
                reason = reason(info.reason),
                description = info.description,
                status = info.status,
            )
        }
    }

    // Numbers rather than constants for the reasons newer than API 30.
    private fun reason(code: Int): String = when (code) {
        ApplicationExitInfo.REASON_EXIT_SELF -> "exit self"
        ApplicationExitInfo.REASON_SIGNALED -> "signaled"
        ApplicationExitInfo.REASON_LOW_MEMORY -> "low memory"
        ApplicationExitInfo.REASON_CRASH -> "crash"
        ApplicationExitInfo.REASON_CRASH_NATIVE -> "native crash"
        ApplicationExitInfo.REASON_ANR -> "anr"
        ApplicationExitInfo.REASON_INITIALIZATION_FAILURE -> "initialization failure"
        ApplicationExitInfo.REASON_PERMISSION_CHANGE -> "permission change"
        ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE -> "excessive resource usage"
        ApplicationExitInfo.REASON_USER_REQUESTED -> "user requested"
        ApplicationExitInfo.REASON_USER_STOPPED -> "user stopped"
        ApplicationExitInfo.REASON_DEPENDENCY_DIED -> "dependency died"
        ApplicationExitInfo.REASON_OTHER -> "other"
        14 -> "freezer"
        15 -> "package state change"
        16 -> "package updated"
        else -> "unknown"
    }
}
