@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client.response

import androidx.health.connect.client.changes.Change
import androidx.health.connect.client.records.Record

class ReadRecordsResponse<T : Record>(val records: List<T>, val pageToken: String?)

class InsertRecordsResponse(val recordIdsList: List<String>)

class ChangesResponse(
    val changes: List<Change>,
    val nextChangesToken: String,
    val hasMore: Boolean,
    val changesTokenExpired: Boolean,
)
