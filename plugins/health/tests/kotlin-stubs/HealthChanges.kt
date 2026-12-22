@file:Suppress("unused")

package androidx.health.connect.client.changes

import androidx.health.connect.client.records.Record

interface Change

class UpsertionChange(val record: Record) : Change

class DeletionChange(val recordId: String) : Change
