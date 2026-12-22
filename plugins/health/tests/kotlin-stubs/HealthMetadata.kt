@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client.records.metadata

import java.time.Instant

class DataOrigin(val packageName: String)

class Device(val type: Int, val manufacturer: String? = null, val model: String? = null) {
    companion object {
        const val TYPE_UNKNOWN: Int = 0
        const val TYPE_PHONE: Int = 2
    }
}

class Metadata internal constructor(
    val id: String,
    val dataOrigin: DataOrigin,
    val lastModifiedTime: Instant,
    val clientRecordId: String?,
    val clientRecordVersion: Long,
    val recordingMethod: Int,
    val device: Device?,
) {
    companion object {
        const val RECORDING_METHOD_UNKNOWN: Int = 0
        const val RECORDING_METHOD_ACTIVELY_RECORDED: Int = 1
        const val RECORDING_METHOD_AUTOMATICALLY_RECORDED: Int = 2
        const val RECORDING_METHOD_MANUAL_ENTRY: Int = 3

        private fun of(clientRecordId: String, version: Long, method: Int, device: Device?) =
            Metadata("", DataOrigin(""), Instant.EPOCH, clientRecordId, version, method, device)

        fun manualEntry(clientRecordId: String, clientRecordVersion: Long = 0, device: Device? = null): Metadata =
            of(clientRecordId, clientRecordVersion, RECORDING_METHOD_MANUAL_ENTRY, device)

        fun activelyRecorded(device: Device, clientRecordId: String, clientRecordVersion: Long = 0): Metadata =
            of(clientRecordId, clientRecordVersion, RECORDING_METHOD_ACTIVELY_RECORDED, device)

        fun autoRecorded(device: Device, clientRecordId: String, clientRecordVersion: Long = 0): Metadata =
            of(clientRecordId, clientRecordVersion, RECORDING_METHOD_AUTOMATICALLY_RECORDED, device)

        fun unknownRecordingMethod(clientRecordId: String, clientRecordVersion: Long = 0, device: Device? = null): Metadata =
            of(clientRecordId, clientRecordVersion, RECORDING_METHOD_UNKNOWN, device)
    }
}
