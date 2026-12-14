// The `IstmoRuntime` surface generated clients, services, workers and
// plugin backends call; the real object needs the Android SDK and the
// Rust library.
@file:Suppress("UNUSED_PARAMETER")

package dev.istmo.runtime

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow

object IstmoRuntime {
    const val SERVICE_ID_META_DATA: String = "dev.istmo.service.id"
    suspend fun call(pluginId: String, method: String, payload: ByteArray): ByteArray = ByteArray(0)
    suspend fun call(pluginId: String, instanceId: Long, method: String, payload: ByteArray): ByteArray =
        ByteArray(0)
    fun stream(pluginId: String, method: String, payload: ByteArray): Flow<ByteArray> = emptyFlow()
    fun start(): Boolean = true
    fun registerService(pluginId: String, service: android.app.Service) {}
    fun unregisterService(pluginId: String) {}
    fun service(pluginId: String): android.app.Service? = null
    fun allocHandleId(pluginId: String): Long = 1L
    fun forgetHandle(handleId: Long) {}
    fun registerObject(obj: Any): Long = 1L
    fun objectAny(handleId: Long): Any? = null
    fun releaseObject(handleId: Long) {}
}
