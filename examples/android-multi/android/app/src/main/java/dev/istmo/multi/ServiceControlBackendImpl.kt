package dev.istmo.multi

import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.PowerManager
import android.os.Process
import androidx.core.app.NotificationCompat
import dev.istmo.multi.gen.NotificationSpec
import dev.istmo.multi.gen.ServiceControlBackend
import dev.istmo.multi.gen.ServiceControlError
import dev.istmo.multi.gen.ServiceState
import dev.istmo.multi.gen.ServiceStatus
import dev.istmo.multi.gen.WakelockToken
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoRuntime
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

/**
 * `istmo.service_control` on Android. The self-oriented calls act on the
 * running service registered under the service id; the by-name calls
 * act on this app's own `#[istmo::service]` classes, found by the
 * plugin id their generated `<service>` element carries
 * ([IstmoRuntime.SERVICE_ID_META_DATA]). Other apps' services are not
 * reachable: any other name is not installed.
 */
class ServiceControlBackendImpl(private val appContext: Context) : ServiceControlBackend {

    private val wakelocks = ConcurrentHashMap<ULong, PowerManager.WakeLock>()
    private val nextToken = AtomicLong(1L)

    override suspend fun start_foreground(service_id: String, spec: NotificationSpec) {
        val service = requireService(service_id)
        ensureChannel(spec.channelId)
        val notification = buildNotification(spec)
        val type = spec.foregroundServiceType?.toInt()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && type != null) {
            service.startForeground(spec.notificationId, notification, type)
        } else {
            @Suppress("DEPRECATION")
            service.startForeground(spec.notificationId, notification)
        }
    }

    override suspend fun update_notification(service_id: String, spec: NotificationSpec) {
        requireService(service_id)
        ensureChannel(spec.channelId)
        val nm = appContext.getSystemService(NotificationManager::class.java)
        nm.notify(spec.notificationId, buildNotification(spec))
    }

    override suspend fun stop_foreground(service_id: String, remove_notification: Boolean) {
        val service = requireService(service_id)
        val flags = if (remove_notification) {
            Service.STOP_FOREGROUND_REMOVE
        } else {
            Service.STOP_FOREGROUND_DETACH
        }
        service.stopForeground(flags)
    }

    override suspend fun acquire_wakelock(service_id: String, tag: String): WakelockToken {
        requireService(service_id)
        val powerManager = appContext.getSystemService(PowerManager::class.java)
        val lock = powerManager.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "istmo:$tag")
        try {
            lock.acquire()
        } catch (t: SecurityException) {
            throw BackendException(
                ServiceControlError.WakelockDenied(t.message ?: "SecurityException"),
            )
        }
        val token = nextToken.getAndIncrement().toULong()
        wakelocks[token] = lock
        return WakelockToken(token)
    }

    override suspend fun release_wakelock(service_id: String, token: WakelockToken) {

        wakelocks.remove(token.token)?.let { if (it.isHeld) it.release() }
    }

    override suspend fun stop_self(service_id: String) {
        requireService(service_id).stopSelf()
    }

    override suspend fun status(name: String): ServiceStatus {
        checkName(name)
        val info = declaredService(name) ?: return ServiceStatus(ServiceState.NotInstalled, null)
        if (IstmoRuntime.service(name) != null) {
            return ServiceStatus(ServiceState.Running, Process.myPid().toUInt())
        }
        // A service in its own `android:process` is not in this process's
        // registry; the system still lists this app's own services.
        val component = ComponentName(appContext.packageName, info.name)
        val activityManager = appContext.getSystemService(ActivityManager::class.java)
        @Suppress("DEPRECATION")
        val running = activityManager.getRunningServices(Int.MAX_VALUE)
            .firstOrNull { it.service == component && it.started }
        return if (running != null) {
            ServiceStatus(ServiceState.Running, running.pid.toUInt())
        } else {
            ServiceStatus(ServiceState.Stopped, null)
        }
    }

    override suspend fun start(name: String) {
        checkName(name)
        val info = declaredService(name)
            ?: throw BackendException(ServiceControlError.NotInstalled(name))
        val intent = Intent().setComponent(ComponentName(appContext.packageName, info.name))
        val foreground = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
            info.foregroundServiceType != 0
        try {
            if (foreground) {
                appContext.startForegroundService(intent)
            } else {
                appContext.startService(intent)
            }
        } catch (e: SecurityException) {
            throw BackendException(ServiceControlError.AccessDenied)
        } catch (e: IllegalStateException) {
            // Background start restrictions (`ForegroundServiceStartNotAllowedException`
            // is one).
            throw BackendException(ServiceControlError.Platform(e.message ?: e.toString()))
        }
    }

    override suspend fun stop(name: String) {
        checkName(name)
        val info = declaredService(name)
            ?: throw BackendException(ServiceControlError.NotInstalled(name))
        val intent = Intent().setComponent(ComponentName(appContext.packageName, info.name))
        try {
            appContext.stopService(intent)
        } catch (e: SecurityException) {
            throw BackendException(ServiceControlError.AccessDenied)
        }
    }

    /** The app's `<service>` generated for the `#[istmo::service]` [name]. */
    private fun declaredService(name: String): ServiceInfo? {
        val flags = PackageManager.GET_SERVICES or PackageManager.GET_META_DATA
        @Suppress("DEPRECATION")
        val services = appContext.packageManager.getPackageInfo(appContext.packageName, flags).services
        return services?.firstOrNull {
            it.metaData?.getString(IstmoRuntime.SERVICE_ID_META_DATA) == name
        }
    }

    private fun checkName(name: String) {
        val valid = name.length in 1..256 && name.first().isLetterOrDigit() &&
            name.all { it.isLetterOrDigit() || it in ".-_@" } &&
            name.all { it.code < 128 }
        if (!valid) throw BackendException(ServiceControlError.InvalidName(name))
    }

    private fun requireService(serviceId: String): Service =
        IstmoRuntime.service(serviceId)
            ?: throw BackendException(ServiceControlError.UnknownService(serviceId))

    private fun ensureChannel(channelId: String) {
        val nm = appContext.getSystemService(NotificationManager::class.java)
        if (nm.getNotificationChannel(channelId) != null) return
        val channel = NotificationChannel(
            channelId,
            channelId,
            NotificationManager.IMPORTANCE_LOW,
        )
        nm.createNotificationChannel(channel)
    }

    private fun buildNotification(spec: NotificationSpec): Notification {
        val icon = appContext.applicationInfo.icon
        return NotificationCompat.Builder(appContext, spec.channelId)
            .setContentTitle(spec.title)
            .setContentText(spec.body)
            .setSmallIcon(if (icon != 0) icon else android.R.drawable.stat_notify_sync)
            .setOngoing(spec.ongoing)
            .build()
    }
}

