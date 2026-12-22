// Stand-in for the Jetpack Health Connect client surface (connect-client
// 1.1.0) the health native backend uses. Signatures follow the library;
// behaviour is empty.
@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client

import androidx.health.connect.client.records.Record
import androidx.health.connect.client.request.ChangesTokenRequest
import androidx.health.connect.client.request.ReadRecordsRequest
import androidx.health.connect.client.response.ChangesResponse
import androidx.health.connect.client.response.InsertRecordsResponse
import androidx.health.connect.client.response.ReadRecordsResponse
import kotlin.reflect.KClass

interface HealthConnectClient {
    val permissionController: PermissionController
    val features: HealthConnectFeatures

    suspend fun insertRecords(records: List<Record>): InsertRecordsResponse
    suspend fun deleteRecords(recordType: KClass<out Record>, recordIdsList: List<String>, clientRecordIdsList: List<String>)
    suspend fun <T : Record> readRecords(request: ReadRecordsRequest<T>): ReadRecordsResponse<T>
    suspend fun getChangesToken(request: ChangesTokenRequest): String
    suspend fun getChanges(changesToken: String): ChangesResponse

    companion object {
        const val DEFAULT_PROVIDER_PACKAGE_NAME: String = "com.google.android.apps.healthdata"
        const val SDK_UNAVAILABLE: Int = 1
        const val SDK_UNAVAILABLE_PROVIDER_UPDATE_REQUIRED: Int = 2
        const val SDK_AVAILABLE: Int = 3
        val ACTION_HEALTH_CONNECT_SETTINGS: String get() = "androidx.health.ACTION_HEALTH_CONNECT_SETTINGS"

        fun getSdkStatus(context: android.content.Context, providerPackageName: String = DEFAULT_PROVIDER_PACKAGE_NAME): Int =
            SDK_UNAVAILABLE

        fun getOrCreate(context: android.content.Context, providerPackageName: String = DEFAULT_PROVIDER_PACKAGE_NAME): HealthConnectClient =
            throw IllegalStateException("stub")
    }
}

interface HealthConnectFeatures {
    fun getFeatureStatus(feature: Int): Int

    companion object {
        const val FEATURE_READ_HEALTH_DATA_IN_BACKGROUND: Int = 1
        const val FEATURE_READ_HEALTH_DATA_HISTORY: Int = 4
        const val FEATURE_STATUS_UNAVAILABLE: Int = 1
        const val FEATURE_STATUS_AVAILABLE: Int = 2
    }
}

interface PermissionController {
    suspend fun getGrantedPermissions(): Set<String>
    suspend fun revokeAllPermissions()

    companion object {
        fun createRequestPermissionResultContract(
            providerPackageName: String = HealthConnectClient.DEFAULT_PROVIDER_PACKAGE_NAME,
        ): androidx.activity.result.contract.ActivityResultContract<Set<String>, Set<String>> =
            object : androidx.activity.result.contract.ActivityResultContract<Set<String>, Set<String>>() {}
    }
}
