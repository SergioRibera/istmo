package dev.istmo.plugins.health

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.RemoteException
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.health.connect.client.HealthConnectClient
import androidx.health.connect.client.HealthConnectFeatures
import androidx.health.connect.client.PermissionController
import androidx.health.connect.client.changes.DeletionChange
import androidx.health.connect.client.changes.UpsertionChange
import androidx.health.connect.client.permission.HealthPermission
import androidx.health.connect.client.records.ActiveCaloriesBurnedRecord
import androidx.health.connect.client.records.BodyFatRecord
import androidx.health.connect.client.records.DistanceRecord
import androidx.health.connect.client.records.ExerciseLap
import androidx.health.connect.client.records.ExerciseSessionRecord
import androidx.health.connect.client.records.HeartRateRecord
import androidx.health.connect.client.records.HeightRecord
import androidx.health.connect.client.records.MenstruationFlowRecord
import androidx.health.connect.client.records.MenstruationPeriodRecord
import androidx.health.connect.client.records.RestingHeartRateRecord
import androidx.health.connect.client.records.SleepSessionRecord
import androidx.health.connect.client.records.StepsRecord
import androidx.health.connect.client.records.WeightRecord
import androidx.health.connect.client.records.metadata.DataOrigin
import androidx.health.connect.client.records.metadata.Device
import androidx.health.connect.client.request.ChangesTokenRequest
import androidx.health.connect.client.request.ReadRecordsRequest
import androidx.health.connect.client.time.TimeRangeFilter
import androidx.health.connect.client.units.Percentage
import dev.istmo.runtime.BackendException
import dev.istmo.runtime.IstmoActivityBound
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.lang.ref.WeakReference
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset
import kotlin.coroutines.cancellation.CancellationException
import kotlin.coroutines.resume
import kotlin.reflect.KClass
import kotlinx.coroutines.CancellableContinuation
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.withContext
import androidx.health.connect.client.records.Record as HcRecord
import androidx.health.connect.client.records.metadata.Metadata as HcMetadata
import androidx.health.connect.client.units.Energy as HcEnergy
import androidx.health.connect.client.units.Length as HcLength
import androidx.health.connect.client.units.Mass as HcMass

/**
 * Reference Android backend for `istmo.health` over Jetpack Health Connect
 * (`androidx.health.connect:connect-client` 1.1.0, minSdk 26).
 *
 * * Availability: `HealthConnectClient.getSdkStatus`, the provider's
 *   package telling "not installed" from "update required".
 * * Permissions: the manifest's requested permissions (each record
 *   group's cargo feature declares its own) decide `NotDeclared`;
 *   `PermissionController.getGrantedPermissions` the rest. The request
 *   dialog runs through the host activity's `ActivityResultRegistry`
 *   under a fixed key, so it survives a recreation ([IstmoActivityBound]).
 * * Change feed: the first call takes a changes token, then pages through
 *   the stored records (`readRecords`); later calls follow `getChanges`.
 *   Both positions travel in the opaque anchor the app stores.
 * * Writes: `insertRecords` with `clientRecordId` / `clientRecordVersion`
 *   (Health Connect keeps the higher version), one transaction per call.
 *   A workout's energy and distance go in `ActiveCaloriesBurnedRecord` /
 *   `DistanceRecord` under `<client id>#energy` / `#distance`, when their
 *   write permissions are granted.
 */
class HealthBackendImpl(
    // Only used to register the permission launcher; not kept.
    activity: ComponentActivity,
) : HealthBackend, IstmoActivityBound {

    private val context: Context = activity.applicationContext

    @Volatile
    private var cachedClient: HealthConnectClient? = null

    /** One permission dialog at a time. */
    private val dialogMutex = Mutex()

    @Volatile
    private var pending: CancellableContinuation<Set<String>>? = null

    @Volatile
    private var hostRef = WeakReference<ComponentActivity>(null)

    // Declared after [hostRef], which [register] sets.
    @Volatile
    private var launcher: ActivityResultLauncher<Set<String>> = register(activity)

    override fun attachActivity(activity: Activity) {
        val host = activity as ComponentActivity
        // Registering the key again on the same registry replaces it.
        if (host === hostRef.get()) return
        val previous = launcher
        launcher = register(host)
        previous.unregister()
    }

    private fun register(activity: ComponentActivity): ActivityResultLauncher<Set<String>> {
        hostRef = WeakReference(activity)
        return activity.activityResultRegistry.register(
            PERMISSIONS_KEY,
            PermissionController.createRequestPermissionResultContract(),
        ) { granted ->
            val cont = pending ?: return@register
            pending = null
            cont.resume(granted)
        }
    }

    // ---- availability -------------------------------------------------

    override suspend fun availability(): Availability =
        when (HealthConnectClient.getSdkStatus(context, PROVIDER)) {
            HealthConnectClient.SDK_AVAILABLE -> Availability.Available
            HealthConnectClient.SDK_UNAVAILABLE_PROVIDER_UPDATE_REQUIRED ->
                if (providerInstalled()) Availability.UpdateRequired else Availability.NotInstalled
            // Android 9 to 13 run Health Connect as an app from the store;
            // 14 and later ship it with the system.
            else -> if (Build.VERSION.SDK_INT in Build.VERSION_CODES.P until Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
                !providerInstalled()
            ) {
                Availability.NotInstalled
            } else {
                Availability.Unsupported
            }
        }

    private fun providerInstalled(): Boolean = try {
        packageInfo(PROVIDER, 0)
        true
    } catch (_: PackageManager.NameNotFoundException) {
        false
    }

    private fun packageInfo(packageName: String, flags: Int) =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.packageManager.getPackageInfo(packageName, PackageManager.PackageInfoFlags.of(flags.toLong()))
        } else {
            @Suppress("DEPRECATION")
            context.packageManager.getPackageInfo(packageName, flags)
        }

    override suspend fun open_provider() {
        val intent = when (val state = availability()) {
            Availability.Available -> Intent(HealthConnectClient.ACTION_HEALTH_CONNECT_SETTINGS)
            Availability.NotInstalled, Availability.UpdateRequired ->
                // The install / update flow of the Health Connect docs.
                Intent(Intent.ACTION_VIEW, Uri.parse("market://details?id=$PROVIDER&url=healthconnect%3A%2F%2Fonboarding"))
                    .setPackage("com.android.vending")
                    .putExtra("overlay", true)
                    .putExtra("callerId", context.packageName)
            Availability.Unsupported, Availability.Restricted -> throw BackendException(HealthError.NotAvailable(state))
        }
        withContext(Dispatchers.Main) {
            val host = hostRef.get()?.takeUnless { it.isFinishing || it.isDestroyed }
            try {
                if (host != null) {
                    host.startActivity(intent)
                } else {
                    context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                }
            } catch (e: ActivityNotFoundException) {
                throw BackendException(HealthError.Backend(e.message ?: "no app can open Health Connect"))
            }
        }
    }

    private suspend fun client(): HealthConnectClient {
        cachedClient?.let { return it }
        val state = availability()
        if (state != Availability.Available) throw BackendException(HealthError.NotAvailable(state))
        return HealthConnectClient.getOrCreate(context, PROVIDER).also { cachedClient = it }
    }

    // ---- permissions --------------------------------------------------

    private fun declaredPermissions(): Set<String> =
        packageInfo(context.packageName, PackageManager.GET_PERMISSIONS).requestedPermissions?.toSet() ?: emptySet()

    override suspend fun permission_status(permissions: List<Permission>): List<PermissionStatus> = guard(null) {
        val client = client()
        val granted = client.permissionController.getGrantedPermissions()
        statuses(client, permissions, granted, declaredPermissions())
    }

    private fun statuses(
        client: HealthConnectClient,
        permissions: List<Permission>,
        granted: Set<String>,
        declared: Set<String>,
    ): List<PermissionStatus> = permissions.map { permission ->
        val name = Permissions.names(permission).first()
        val state = when {
            permission == Permission.ReadHistory && !historyAvailable(client) -> PermissionState.Unsupported
            name !in declared -> PermissionState.NotDeclared
            name in granted -> PermissionState.Granted
            else -> PermissionState.NotGranted
        }
        PermissionStatus(permission, state)
    }

    private fun historyAvailable(client: HealthConnectClient): Boolean =
        client.features.getFeatureStatus(HealthConnectFeatures.FEATURE_READ_HEALTH_DATA_HISTORY) ==
            HealthConnectFeatures.FEATURE_STATUS_AVAILABLE

    override suspend fun request_permissions(permissions: List<Permission>): List<PermissionStatus> = guard(null) {
        val client = client()
        val declared = declaredPermissions()
        val wanted = permissions
            .filter { it != Permission.ReadHistory || historyAvailable(client) }
            .flatMap { Permissions.names(it) }
            .filter { it in declared }
            .toSet()
        val granted = client.permissionController.getGrantedPermissions()
        if (!granted.containsAll(wanted)) {
            showDialog(wanted - granted)
        }
        statuses(client, permissions, client.permissionController.getGrantedPermissions(), declared)
    }

    private suspend fun showDialog(permissions: Set<String>) {
        if (!dialogMutex.tryLock()) throw BackendException(HealthError.DialogShowing)
        try {
            withContext(Dispatchers.Main) {
                val host = hostRef.get()
                if (host == null || host.isFinishing || host.isDestroyed) {
                    throw BackendException(HealthError.NoActivity)
                }
                suspendCancellableCoroutine { cont ->
                    pending = cont
                    cont.invokeOnCancellation { pending = null }
                    try {
                        launcher.launch(permissions)
                    } catch (e: RuntimeException) {
                        pending = null
                        val error = HealthError.Backend(e.message ?: "the permission dialog failed to open")
                        cont.resumeWith(Result.failure(BackendException(error)))
                    }
                }
            }
        } finally {
            dialogMutex.unlock()
        }
    }

    // ---- reading ------------------------------------------------------

    override suspend fun read(request: ReadRequest): ReadPage = guard(Permission.Read(request.kind)) {
        val client = client()
        val filter = TimeRangeFilter.between(Convert.instant(request.interval.start), Convert.instant(request.interval.end))
        val token = request.page?.let { Tokens.pageToken(it.bytes) }
        val (records, next) = readPage(client, request.kind, filter, Tokens.pageSize(request.limit), token)
        ReadPage(convert(client, records), next?.let { PageToken(Tokens.pageBytes(it)) })
    }

    private suspend fun readPage(
        client: HealthConnectClient,
        kind: RecordKind,
        filter: TimeRangeFilter,
        size: Int,
        token: String?,
    ): Pair<List<HcRecord>, String?> = when (kind) {
        RecordKind.Workout -> page(client, ExerciseSessionRecord::class, filter, size, token)
        RecordKind.HeartRate -> page(client, HeartRateRecord::class, filter, size, token)
        RecordKind.RestingHeartRate -> page(client, RestingHeartRateRecord::class, filter, size, token)
        RecordKind.BodyMass -> page(client, WeightRecord::class, filter, size, token)
        RecordKind.BodyFat -> page(client, BodyFatRecord::class, filter, size, token)
        RecordKind.Height -> page(client, HeightRecord::class, filter, size, token)
        RecordKind.Steps -> page(client, StepsRecord::class, filter, size, token)
        RecordKind.ActiveEnergy -> page(client, ActiveCaloriesBurnedRecord::class, filter, size, token)
        RecordKind.Sleep -> page(client, SleepSessionRecord::class, filter, size, token)
        RecordKind.MenstrualFlow -> page(client, MenstruationFlowRecord::class, filter, size, token)
        RecordKind.MenstrualPeriod -> page(client, MenstruationPeriodRecord::class, filter, size, token)
    }

    private suspend fun <T : HcRecord> page(
        client: HealthConnectClient,
        type: KClass<T>,
        filter: TimeRangeFilter,
        size: Int,
        token: String?,
        origins: Set<DataOrigin> = emptySet(),
    ): Pair<List<HcRecord>, String?> {
        val response = client.readRecords(
            ReadRecordsRequest(
                recordType = type,
                timeRangeFilter = filter,
                dataOriginFilter = origins,
                ascendingOrder = true,
                pageSize = size,
                pageToken = token,
            ),
        )
        return response.records to response.pageToken
    }

    /** Every record of [type] in [filter] from [origins], up to [MAX_SUMMARY_PAGES] pages. */
    private suspend fun <T : HcRecord> readAll(
        client: HealthConnectClient,
        type: KClass<T>,
        filter: TimeRangeFilter,
        origins: Set<DataOrigin>,
    ): List<HcRecord> {
        val out = ArrayList<HcRecord>()
        var token: String? = null
        repeat(MAX_SUMMARY_PAGES) {
            val (records, next) = page(client, type, filter, Tokens.MAX_PAGE, token, origins)
            out += records
            token = next ?: return out
        }
        return out
    }

    private suspend fun convert(client: HealthConnectClient, records: List<HcRecord>): List<HealthRecord> {
        val sessions = records.filterIsInstance<ExerciseSessionRecord>()
        val summaries = if (sessions.isEmpty()) emptyMap() else summarize(client, sessions)
        return records.mapNotNull { record -> Convert.record(record, context.packageName, summaries[record.metadata.id]) }
    }

    /**
     * Energy, distance and heart rate of [sessions], from the records of the
     * same app inside each session; kinds without a granted read permission
     * are left out.
     */
    private suspend fun summarize(
        client: HealthConnectClient,
        sessions: List<ExerciseSessionRecord>,
    ): Map<String, Summary> {
        val granted = client.permissionController.getGrantedPermissions()
        val filter = TimeRangeFilter.between(sessions.minOf { it.startTime }, sessions.maxOf { it.endTime })
        val origins = sessions.map { it.metadata.dataOrigin }.toSet()
        suspend fun <T : HcRecord> load(type: KClass<T>): List<HcRecord> =
            if (HealthPermission.getReadPermission(type) in granted) {
                try {
                    readAll(client, type, filter, origins)
                } catch (_: SecurityException) {
                    emptyList()
                }
            } else {
                emptyList()
            }
        val energy = load(ActiveCaloriesBurnedRecord::class).filterIsInstance<ActiveCaloriesBurnedRecord>()
        val distance = load(DistanceRecord::class).filterIsInstance<DistanceRecord>()
        val heart = load(HeartRateRecord::class).filterIsInstance<HeartRateRecord>()
        return sessions.associate { session ->
            val origin = session.metadata.dataOrigin.packageName
            fun inside(start: Instant, end: Instant, from: String) =
                from == origin && !start.isBefore(session.startTime) && !end.isAfter(session.endTime)
            val joules = energy
                .filter { inside(it.startTime, it.endTime, it.metadata.dataOrigin.packageName) }
                .takeIf { it.isNotEmpty() }
                ?.sumOf { it.energy.inJoules }
            val meters = distance
                .filter { inside(it.startTime, it.endTime, it.metadata.dataOrigin.packageName) }
                .takeIf { it.isNotEmpty() }
                ?.sumOf { it.distance.inMeters }
            val beats = heart
                .filter { it.metadata.dataOrigin.packageName == origin }
                .flatMap { it.samples }
                .filter { !it.time.isBefore(session.startTime) && !it.time.isAfter(session.endTime) }
                .map { it.beatsPerMinute }
            session.metadata.id to Summary(
                energy = joules?.let { Energy(Convert.count(it)) },
                distance = meters?.let { Length(Convert.count(it * 1000)) },
                averageHeartRate = beats.takeIf { it.isNotEmpty() }?.let { Convert.rate(it.average()) },
                maxHeartRate = beats.maxOrNull()?.let { Convert.rate(it.toDouble()) },
            )
        }
    }

    // ---- change feed --------------------------------------------------

    override suspend fun changes(request: ChangesRequest): ChangesPage = guard(Permission.Read(request.kind)) {
        val client = client()
        val type = Permissions.type(request.kind)
        val anchor = request.anchor?.let { Tokens.anchor(it.bytes) }
            ?: Tokens.Anchor.Initial(
                changesToken = client.getChangesToken(ChangesTokenRequest(setOf(type))),
                since = request.since?.unixMillis,
                pageToken = null,
            )
        when (anchor) {
            is Tokens.Anchor.Initial -> {
                // The stored records first; changes made meanwhile come
                // through the token taken before the first page.
                val filter = anchor.since?.let { TimeRangeFilter.after(Instant.ofEpochMilli(it)) } ?: TimeRangeFilter()
                val (records, next) = readPage(client, request.kind, filter, Tokens.pageSize(request.limit), anchor.pageToken)
                val following = if (next != null) {
                    anchor.copy(pageToken = next)
                } else {
                    Tokens.Anchor.Following(anchor.changesToken)
                }
                ChangesPage(
                    changes = convert(client, records).map { Change.Upserted(it) },
                    anchor = SyncAnchor(Tokens.anchorBytes(following)),
                    hasMore = true,
                )
            }
            is Tokens.Anchor.Following -> {
                val response = client.getChanges(anchor.changesToken)
                if (response.changesTokenExpired) throw BackendException(HealthError.AnchorExpired)
                val upserted = response.changes.filterIsInstance<UpsertionChange>()
                    .map { it.record }
                    .filter { type.isInstance(it) }
                val converted = convert(client, upserted).associateBy { it.id.value }
                val out = response.changes.mapNotNull { change ->
                    when (change) {
                        is UpsertionChange -> converted[change.record.metadata.id]?.let { Change.Upserted(it) }
                        is DeletionChange -> Change.Deleted(DeletedRecord(RecordId(change.recordId), null))
                        else -> null
                    }
                }
                ChangesPage(
                    changes = out,
                    anchor = SyncAnchor(Tokens.anchorBytes(Tokens.Anchor.Following(response.nextChangesToken))),
                    hasMore = response.hasMore,
                )
            }
        }
    }

    // ---- writing ------------------------------------------------------

    override suspend fun write(records: List<NewRecord>): List<WrittenRecord> = guard(null) {
        val client = client()
        val granted = client.permissionController.getGrantedPermissions()
        val built = ArrayList<HcRecord>()
        val primary = IntArray(records.size)
        for ((index, record) in records.withIndex()) {
            primary[index] = built.size
            built += Writer.records(record, granted)
        }
        val ids = try {
            client.insertRecords(built).recordIdsList
        } catch (e: SecurityException) {
            val kind = records.map { Convert.kind(it.data) }.firstOrNull { kind ->
                HealthPermission.getWritePermission(Permissions.type(kind)) !in granted
            }
            throw BackendException(
                kind?.let { HealthError.PermissionDenied(Permission.Write(it)) }
                    ?: HealthError.Backend(e.message ?: "write refused"),
            )
        }
        records.mapIndexed { index, record ->
            val id = ids.getOrNull(primary[index]) ?: throw BackendException(HealthError.Backend("no id for a written record"))
            WrittenRecord(record.clientId, RecordId(id))
        }
    }

    override suspend fun delete(request: DeleteRequest) = guard(Permission.Write(request.kind)) {
        if (request.clientIds.isEmpty()) return@guard
        val client = client()
        val ids = request.clientIds.map { it.value }
        client.deleteRecords(Permissions.type(request.kind), emptyList(), ids)
        if (request.kind == RecordKind.Workout) {
            for ((type, suffix) in listOf(ActiveCaloriesBurnedRecord::class to ENERGY_SUFFIX, DistanceRecord::class to DISTANCE_SUFFIX)) {
                try {
                    client.deleteRecords(type, emptyList(), ids.map { it + suffix })
                } catch (_: SecurityException) {
                    // Written only with that permission granted.
                }
            }
        }
    }

    // ---- errors -------------------------------------------------------

    /** Run [block], turning Health Connect's exceptions into [HealthError]s. */
    private suspend fun <T> guard(permission: Permission?, block: suspend () -> T): T = try {
        block()
    } catch (e: CancellationException) {
        throw e
    } catch (e: BackendException) {
        throw e
    } catch (e: SecurityException) {
        throw BackendException(
            permission?.let { HealthError.PermissionDenied(it) } ?: HealthError.Backend(e.message ?: "permission refused"),
        )
    } catch (e: IllegalArgumentException) {
        throw BackendException(HealthError.InvalidRecord(e.message ?: "refused by Health Connect"))
    } catch (e: IllegalStateException) {
        throw BackendException(HealthError.NotAvailable(availability()))
    } catch (e: RemoteException) {
        // Health Connect reports quota hits as a remote failure; no
        // dedicated exception exists.
        val message = e.message ?: "Health Connect call failed"
        throw BackendException(
            if (message.contains("rate limit", ignoreCase = true)) HealthError.RateLimited else HealthError.Backend(message),
        )
    } catch (e: IOException) {
        throw BackendException(HealthError.Backend(e.message ?: "Health Connect storage failed"))
    }

    private companion object {
        const val PROVIDER = "com.google.android.apps.healthdata"
        const val PERMISSIONS_KEY = "dev.istmo.plugins.health.permissions"
        const val MAX_SUMMARY_PAGES = 10
    }
}

const val ENERGY_SUFFIX = "#energy"
const val DISTANCE_SUFFIX = "#distance"

/** Summaries of a workout from the records inside it. */
internal class Summary(
    val energy: Energy?,
    val distance: Length?,
    val averageHeartRate: HeartRate?,
    val maxHeartRate: HeartRate?,
)

/** Record types and permission names per kind. */
internal object Permissions {
    fun type(kind: RecordKind): KClass<out HcRecord> = when (kind) {
        RecordKind.Workout -> ExerciseSessionRecord::class
        RecordKind.HeartRate -> HeartRateRecord::class
        RecordKind.RestingHeartRate -> RestingHeartRateRecord::class
        RecordKind.BodyMass -> WeightRecord::class
        RecordKind.BodyFat -> BodyFatRecord::class
        RecordKind.Height -> HeightRecord::class
        RecordKind.Steps -> StepsRecord::class
        RecordKind.ActiveEnergy -> ActiveCaloriesBurnedRecord::class
        RecordKind.Sleep -> SleepSessionRecord::class
        RecordKind.MenstrualFlow -> MenstruationFlowRecord::class
        RecordKind.MenstrualPeriod -> MenstruationPeriodRecord::class
    }

    /**
     * Manifest permission names, the deciding one first. Workouts also ask
     * for distance, which Health Connect keeps apart from the session.
     */
    fun names(permission: Permission): List<String> = when (permission) {
        is Permission.Read -> listOf(HealthPermission.getReadPermission(type(permission.value))) +
            if (permission.value == RecordKind.Workout) listOf(HealthPermission.getReadPermission(DistanceRecord::class)) else emptyList()
        is Permission.Write -> listOf(HealthPermission.getWritePermission(type(permission.value))) +
            if (permission.value == RecordKind.Workout) listOf(HealthPermission.getWritePermission(DistanceRecord::class)) else emptyList()
        Permission.ReadHistory -> listOf(HealthPermission.PERMISSION_READ_HEALTH_DATA_HISTORY)
    }
}

/** Opaque anchors and page tokens: a version byte, then the fields. */
internal object Tokens {
    const val MAX_PAGE = 5000
    private const val VERSION: Int = 1
    private const val INITIAL: Int = 0
    private const val FOLLOWING: Int = 1

    sealed class Anchor {
        data class Initial(val changesToken: String, val since: Long?, val pageToken: String?) : Anchor()
        data class Following(val changesToken: String) : Anchor()
    }

    fun pageSize(limit: UInt): Int = if (limit == 0u) 1000 else limit.coerceAtMost(MAX_PAGE.toUInt()).toInt()

    fun anchorBytes(anchor: Anchor): ByteArray = encode { out ->
        when (anchor) {
            is Anchor.Initial -> {
                out.writeByte(INITIAL)
                out.writeUTF(anchor.changesToken)
                out.writeBoolean(anchor.since != null)
                out.writeLong(anchor.since ?: 0L)
                out.writeBoolean(anchor.pageToken != null)
                out.writeUTF(anchor.pageToken ?: "")
            }
            is Anchor.Following -> {
                out.writeByte(FOLLOWING)
                out.writeUTF(anchor.changesToken)
            }
        }
    }

    fun anchor(bytes: ByteArray): Anchor = decode(bytes) { input ->
        when (input.readByte().toInt()) {
            INITIAL -> {
                val token = input.readUTF()
                val hasSince = input.readBoolean()
                val since = input.readLong().takeIf { hasSince }
                val hasPage = input.readBoolean()
                val page = input.readUTF().takeIf { hasPage }
                Anchor.Initial(token, since, page)
            }
            FOLLOWING -> Anchor.Following(input.readUTF())
            else -> throw BackendException(HealthError.InvalidAnchor)
        }
    }

    fun pageBytes(token: String): ByteArray = encode { it.writeUTF(token) }

    fun pageToken(bytes: ByteArray): String = decode(bytes) { it.readUTF() }

    private fun encode(body: (DataOutputStream) -> Unit): ByteArray {
        val buffer = ByteArrayOutputStream()
        DataOutputStream(buffer).use { out ->
            out.writeByte(VERSION)
            body(out)
        }
        return buffer.toByteArray()
    }

    private fun <T> decode(bytes: ByteArray, body: (DataInputStream) -> T): T = try {
        DataInputStream(bytes.inputStream()).use { input ->
            if (input.readByte().toInt() != VERSION) throw BackendException(HealthError.InvalidAnchor)
            body(input)
        }
    } catch (_: IOException) {
        throw BackendException(HealthError.InvalidAnchor)
    }
}

/** Health Connect records to the plugin's types. */
internal object Convert {
    fun instant(time: Timestamp): Instant = Instant.ofEpochMilli(time.unixMillis)

    fun timestamp(instant: Instant): Timestamp = Timestamp(instant.toEpochMilli())

    fun interval(start: Instant, end: Instant) = Interval(timestamp(start), timestamp(end))

    /** Non-negative, rounded, saturating. */
    fun count(value: Double): ULong = if (value.isNaN() || value <= 0.0) 0uL else Math.round(value).toULong()

    fun rate(bpm: Double): HeartRate = HeartRate(count(bpm).coerceAtMost(UShort.MAX_VALUE.toULong()).toUShort())

    fun kind(data: RecordData): RecordKind = when (data) {
        is RecordData.Workout -> RecordKind.Workout
        is RecordData.HeartRate -> RecordKind.HeartRate
        is RecordData.RestingHeartRate -> RecordKind.RestingHeartRate
        is RecordData.BodyMass -> RecordKind.BodyMass
        is RecordData.BodyFat -> RecordKind.BodyFat
        is RecordData.Height -> RecordKind.Height
        is RecordData.Steps -> RecordKind.Steps
        is RecordData.ActiveEnergy -> RecordKind.ActiveEnergy
        is RecordData.Sleep -> RecordKind.Sleep
        is RecordData.MenstrualFlow -> RecordKind.MenstrualFlow
        is RecordData.MenstrualPeriod -> RecordKind.MenstrualPeriod
    }

    fun record(record: HcRecord, ownPackage: String, summary: Summary?): HealthRecord? {
        val (data, zone) = data(record, summary) ?: return null
        val metadata = record.metadata
        val origin = metadata.dataOrigin.packageName
        val clientId = metadata.clientRecordId
        return HealthRecord(
            id = RecordId(metadata.id),
            source = SourceApp(origin),
            own = origin == ownPackage,
            // Companion records carry `<client id>#<part>`.
            clientId = clientId?.let { ClientRecordId(it.substringBefore('#')) },
            clientVersion = clientId?.let { metadata.clientRecordVersion.coerceAtLeast(0L).toULong() },
            recording = when (metadata.recordingMethod) {
                HcMetadata.RECORDING_METHOD_MANUAL_ENTRY -> RecordingMethod.Manual
                HcMetadata.RECORDING_METHOD_ACTIVELY_RECORDED -> RecordingMethod.Active
                HcMetadata.RECORDING_METHOD_AUTOMATICALLY_RECORDED -> RecordingMethod.Automatic
                else -> RecordingMethod.Unspecified
            },
            zoneOffsetSeconds = zone?.totalSeconds,
            data = data,
        )
    }

    private fun data(record: HcRecord, summary: Summary?): Pair<RecordData, ZoneOffset?>? = when (record) {
        is ExerciseSessionRecord -> RecordData.Workout(
            WorkoutSession(
                activity = activity(record.exerciseType),
                interval = interval(record.startTime, record.endTime),
                title = record.title,
                notes = record.notes,
                energy = summary?.energy,
                distance = summary?.distance,
                averageHeartRate = summary?.averageHeartRate,
                maxHeartRate = summary?.maxHeartRate,
                swimStrokes = null,
                poolLength = null,
                laps = record.laps.map { lap ->
                    Lap(interval(lap.startTime, lap.endTime), lap.length?.let { Length(count(it.inMeters * 1000)) })
                },
            ),
        ) to record.startZoneOffset
        is HeartRateRecord -> RecordData.HeartRate(
            HeartRateSeries(
                interval(record.startTime, record.endTime),
                record.samples.map { HeartRateSample(timestamp(it.time), rate(it.beatsPerMinute.toDouble())) },
            ),
        ) to record.startZoneOffset
        is RestingHeartRateRecord -> RecordData.RestingHeartRate(
            HeartRateSample(timestamp(record.time), rate(record.beatsPerMinute.toDouble())),
        ) to record.zoneOffset
        is WeightRecord -> RecordData.BodyMass(
            MassSample(timestamp(record.time), Mass(count(record.weight.inGrams))),
        ) to record.zoneOffset
        is BodyFatRecord -> RecordData.BodyFat(
            BodyFatSample(
                timestamp(record.time),
                Proportion(count(record.percentage.value * 100).coerceAtMost(10_000uL).toUShort()),
            ),
        ) to record.zoneOffset
        is HeightRecord -> RecordData.Height(
            HeightSample(timestamp(record.time), Length(count(record.height.inMeters * 1000))),
        ) to record.zoneOffset
        is StepsRecord -> RecordData.Steps(
            StepCount(interval(record.startTime, record.endTime), record.count.coerceAtLeast(0L).toULong()),
        ) to record.startZoneOffset
        is ActiveCaloriesBurnedRecord -> RecordData.ActiveEnergy(
            EnergyBurned(interval(record.startTime, record.endTime), Energy(count(record.energy.inJoules))),
        ) to record.startZoneOffset
        is SleepSessionRecord -> RecordData.Sleep(
            SleepSession(
                interval(record.startTime, record.endTime),
                record.title,
                record.stages.map { SleepStage(interval(it.startTime, it.endTime), sleepStage(it.stage)) },
            ),
        ) to record.startZoneOffset
        is MenstruationFlowRecord -> RecordData.MenstrualFlow(
            FlowSample(timestamp(record.time), flowLevel(record.flow), cycleStart = false),
        ) to record.zoneOffset
        is MenstruationPeriodRecord -> RecordData.MenstrualPeriod(
            PeriodSpan(interval(record.startTime, record.endTime)),
        ) to record.startZoneOffset
        else -> null
    }

    fun activity(type: Int): ActivityType = when (type) {
        ExerciseSessionRecord.EXERCISE_TYPE_RUNNING, ExerciseSessionRecord.EXERCISE_TYPE_RUNNING_TREADMILL -> ActivityType.Running
        ExerciseSessionRecord.EXERCISE_TYPE_WALKING -> ActivityType.Walking
        ExerciseSessionRecord.EXERCISE_TYPE_HIKING -> ActivityType.Hiking
        ExerciseSessionRecord.EXERCISE_TYPE_BIKING, ExerciseSessionRecord.EXERCISE_TYPE_BIKING_STATIONARY -> ActivityType.Cycling
        ExerciseSessionRecord.EXERCISE_TYPE_SWIMMING_POOL -> ActivityType.PoolSwimming
        ExerciseSessionRecord.EXERCISE_TYPE_SWIMMING_OPEN_WATER -> ActivityType.OpenWaterSwimming
        ExerciseSessionRecord.EXERCISE_TYPE_STRENGTH_TRAINING -> ActivityType.StrengthTraining
        ExerciseSessionRecord.EXERCISE_TYPE_WEIGHTLIFTING -> ActivityType.Weightlifting
        ExerciseSessionRecord.EXERCISE_TYPE_CALISTHENICS -> ActivityType.Calisthenics
        ExerciseSessionRecord.EXERCISE_TYPE_HIGH_INTENSITY_INTERVAL_TRAINING -> ActivityType.HighIntensityIntervalTraining
        ExerciseSessionRecord.EXERCISE_TYPE_YOGA -> ActivityType.Yoga
        ExerciseSessionRecord.EXERCISE_TYPE_PILATES -> ActivityType.Pilates
        ExerciseSessionRecord.EXERCISE_TYPE_STRETCHING -> ActivityType.Stretching
        ExerciseSessionRecord.EXERCISE_TYPE_ROWING, ExerciseSessionRecord.EXERCISE_TYPE_ROWING_MACHINE -> ActivityType.Rowing
        ExerciseSessionRecord.EXERCISE_TYPE_ELLIPTICAL -> ActivityType.Elliptical
        ExerciseSessionRecord.EXERCISE_TYPE_STAIR_CLIMBING, ExerciseSessionRecord.EXERCISE_TYPE_STAIR_CLIMBING_MACHINE -> ActivityType.StairClimbing
        ExerciseSessionRecord.EXERCISE_TYPE_DANCING -> ActivityType.Dancing
        ExerciseSessionRecord.EXERCISE_TYPE_BOXING -> ActivityType.Boxing
        ExerciseSessionRecord.EXERCISE_TYPE_MARTIAL_ARTS -> ActivityType.MartialArts
        else -> ActivityType.Other
    }

    fun exerciseType(activity: ActivityType): Int = when (activity) {
        ActivityType.Other -> ExerciseSessionRecord.EXERCISE_TYPE_OTHER_WORKOUT
        ActivityType.Running -> ExerciseSessionRecord.EXERCISE_TYPE_RUNNING
        ActivityType.Walking -> ExerciseSessionRecord.EXERCISE_TYPE_WALKING
        ActivityType.Hiking -> ExerciseSessionRecord.EXERCISE_TYPE_HIKING
        ActivityType.Cycling -> ExerciseSessionRecord.EXERCISE_TYPE_BIKING
        ActivityType.PoolSwimming -> ExerciseSessionRecord.EXERCISE_TYPE_SWIMMING_POOL
        ActivityType.OpenWaterSwimming -> ExerciseSessionRecord.EXERCISE_TYPE_SWIMMING_OPEN_WATER
        ActivityType.StrengthTraining -> ExerciseSessionRecord.EXERCISE_TYPE_STRENGTH_TRAINING
        ActivityType.Weightlifting -> ExerciseSessionRecord.EXERCISE_TYPE_WEIGHTLIFTING
        ActivityType.Calisthenics -> ExerciseSessionRecord.EXERCISE_TYPE_CALISTHENICS
        ActivityType.HighIntensityIntervalTraining -> ExerciseSessionRecord.EXERCISE_TYPE_HIGH_INTENSITY_INTERVAL_TRAINING
        ActivityType.Yoga -> ExerciseSessionRecord.EXERCISE_TYPE_YOGA
        ActivityType.Pilates -> ExerciseSessionRecord.EXERCISE_TYPE_PILATES
        ActivityType.Stretching -> ExerciseSessionRecord.EXERCISE_TYPE_STRETCHING
        ActivityType.Rowing -> ExerciseSessionRecord.EXERCISE_TYPE_ROWING
        ActivityType.Elliptical -> ExerciseSessionRecord.EXERCISE_TYPE_ELLIPTICAL
        ActivityType.StairClimbing -> ExerciseSessionRecord.EXERCISE_TYPE_STAIR_CLIMBING
        ActivityType.Dancing -> ExerciseSessionRecord.EXERCISE_TYPE_DANCING
        ActivityType.Boxing -> ExerciseSessionRecord.EXERCISE_TYPE_BOXING
        ActivityType.MartialArts -> ExerciseSessionRecord.EXERCISE_TYPE_MARTIAL_ARTS
    }

    fun sleepStage(stage: Int): SleepStageKind = when (stage) {
        SleepSessionRecord.STAGE_TYPE_AWAKE -> SleepStageKind.Awake
        SleepSessionRecord.STAGE_TYPE_AWAKE_IN_BED -> SleepStageKind.InBed
        SleepSessionRecord.STAGE_TYPE_OUT_OF_BED -> SleepStageKind.OutOfBed
        SleepSessionRecord.STAGE_TYPE_SLEEPING -> SleepStageKind.Asleep
        SleepSessionRecord.STAGE_TYPE_LIGHT -> SleepStageKind.Light
        SleepSessionRecord.STAGE_TYPE_DEEP -> SleepStageKind.Deep
        SleepSessionRecord.STAGE_TYPE_REM -> SleepStageKind.Rem
        else -> SleepStageKind.Unspecified
    }

    fun sleepStageType(kind: SleepStageKind): Int = when (kind) {
        SleepStageKind.Unspecified -> SleepSessionRecord.STAGE_TYPE_UNKNOWN
        SleepStageKind.Awake -> SleepSessionRecord.STAGE_TYPE_AWAKE
        SleepStageKind.InBed -> SleepSessionRecord.STAGE_TYPE_AWAKE_IN_BED
        SleepStageKind.OutOfBed -> SleepSessionRecord.STAGE_TYPE_OUT_OF_BED
        SleepStageKind.Asleep -> SleepSessionRecord.STAGE_TYPE_SLEEPING
        SleepStageKind.Light -> SleepSessionRecord.STAGE_TYPE_LIGHT
        SleepStageKind.Deep -> SleepSessionRecord.STAGE_TYPE_DEEP
        SleepStageKind.Rem -> SleepSessionRecord.STAGE_TYPE_REM
    }

    fun flowLevel(flow: Int): FlowLevel = when (flow) {
        MenstruationFlowRecord.FLOW_LIGHT -> FlowLevel.Light
        MenstruationFlowRecord.FLOW_MEDIUM -> FlowLevel.Medium
        MenstruationFlowRecord.FLOW_HEAVY -> FlowLevel.Heavy
        else -> FlowLevel.Unspecified
    }

    fun flow(level: FlowLevel): Int = when (level) {
        FlowLevel.Unspecified -> MenstruationFlowRecord.FLOW_UNKNOWN
        FlowLevel.Light -> MenstruationFlowRecord.FLOW_LIGHT
        FlowLevel.Medium -> MenstruationFlowRecord.FLOW_MEDIUM
        FlowLevel.Heavy -> MenstruationFlowRecord.FLOW_HEAVY
    }
}

/** The plugin's records to Health Connect records. */
internal object Writer {
    private val phone = Device(type = Device.TYPE_PHONE)

    private fun metadata(record: NewRecord, suffix: String = ""): HcMetadata {
        val id = record.clientId.value + suffix
        val version = record.clientVersion.toLong()
        return when (record.recording) {
            RecordingMethod.Manual -> HcMetadata.manualEntry(id, version)
            RecordingMethod.Active -> HcMetadata.activelyRecorded(phone, id, version)
            RecordingMethod.Automatic -> HcMetadata.autoRecorded(phone, id, version)
            RecordingMethod.Unspecified -> HcMetadata.unknownRecordingMethod(id, version)
        }
    }

    private fun offset(record: NewRecord, at: Instant): ZoneOffset =
        record.zoneOffsetSeconds?.let { ZoneOffset.ofTotalSeconds(it) } ?: ZoneId.systemDefault().rules.getOffset(at)

    private fun mass(mass: Mass) = HcMass.grams(mass.grams.toDouble())

    private fun length(length: Length) = HcLength.meters(length.millimeters.toDouble() / 1000)

    private fun energy(energy: Energy) = HcEnergy.joules(energy.joules.toDouble())

    /** The record, then the companion records a workout is written with. */
    fun records(record: NewRecord, granted: Set<String>): List<HcRecord> {
        val m = metadata(record)
        return when (val data = record.data) {
            is RecordData.Workout -> workout(record, data.value, granted)
            is RecordData.HeartRate -> {
                val s = data.value
                val start = Convert.instant(s.interval.start)
                val end = Convert.instant(s.interval.end)
                listOf(
                    HeartRateRecord(
                        startTime = start,
                        startZoneOffset = offset(record, start),
                        endTime = end,
                        endZoneOffset = offset(record, end),
                        samples = s.samples.map {
                            HeartRateRecord.Sample(Convert.instant(it.time), it.rate.beatsPerMinute.toLong())
                        },
                        metadata = m,
                    ),
                )
            }
            is RecordData.RestingHeartRate -> {
                val at = Convert.instant(data.value.time)
                listOf(RestingHeartRateRecord(at, offset(record, at), data.value.rate.beatsPerMinute.toLong(), m))
            }
            is RecordData.BodyMass -> {
                val at = Convert.instant(data.value.time)
                listOf(WeightRecord(at, offset(record, at), mass(data.value.mass), m))
            }
            is RecordData.BodyFat -> {
                val at = Convert.instant(data.value.time)
                listOf(BodyFatRecord(at, offset(record, at), Percentage(data.value.proportion.basisPoints.toDouble() / 100), m))
            }
            is RecordData.Height -> {
                val at = Convert.instant(data.value.time)
                listOf(HeightRecord(at, offset(record, at), length(data.value.height), m))
            }
            is RecordData.Steps -> {
                val start = Convert.instant(data.value.interval.start)
                val end = Convert.instant(data.value.interval.end)
                listOf(StepsRecord(start, offset(record, start), end, offset(record, end), data.value.count.toLong(), m))
            }
            is RecordData.ActiveEnergy -> {
                val start = Convert.instant(data.value.interval.start)
                val end = Convert.instant(data.value.interval.end)
                listOf(ActiveCaloriesBurnedRecord(start, offset(record, start), end, offset(record, end), energy(data.value.energy), m))
            }
            is RecordData.Sleep -> {
                val s = data.value
                val start = Convert.instant(s.interval.start)
                val end = Convert.instant(s.interval.end)
                listOf(
                    SleepSessionRecord(
                        startTime = start,
                        startZoneOffset = offset(record, start),
                        endTime = end,
                        endZoneOffset = offset(record, end),
                        metadata = m,
                        title = s.title,
                        stages = s.stages.map {
                            SleepSessionRecord.Stage(
                                Convert.instant(it.interval.start),
                                Convert.instant(it.interval.end),
                                Convert.sleepStageType(it.kind),
                            )
                        },
                    ),
                )
            }
            is RecordData.MenstrualFlow -> {
                val at = Convert.instant(data.value.time)
                listOf(MenstruationFlowRecord(at, offset(record, at), m, Convert.flow(data.value.level)))
            }
            is RecordData.MenstrualPeriod -> {
                val start = Convert.instant(data.value.interval.start)
                val end = Convert.instant(data.value.interval.end)
                listOf(MenstruationPeriodRecord(start, offset(record, start), end, offset(record, end), m))
            }
        }
    }

    private fun workout(record: NewRecord, w: WorkoutSession, granted: Set<String>): List<HcRecord> {
        val start = Convert.instant(w.interval.start)
        val end = Convert.instant(w.interval.end)
        val startOffset = offset(record, start)
        val endOffset = offset(record, end)
        val out = ArrayList<HcRecord>()
        out += ExerciseSessionRecord(
            startTime = start,
            startZoneOffset = startOffset,
            endTime = end,
            endZoneOffset = endOffset,
            metadata = metadata(record),
            exerciseType = Convert.exerciseType(w.activity),
            title = w.title,
            notes = w.notes,
            laps = w.laps.map { lap ->
                ExerciseLap(Convert.instant(lap.interval.start), Convert.instant(lap.interval.end), lap.length?.let { length(it) })
            },
        )
        val energy = w.energy
        if (energy != null && HealthPermission.getWritePermission(ActiveCaloriesBurnedRecord::class) in granted) {
            out += ActiveCaloriesBurnedRecord(start, startOffset, end, endOffset, energy(energy), metadata(record, ENERGY_SUFFIX))
        }
        val distance = w.distance
        if (distance != null && HealthPermission.getWritePermission(DistanceRecord::class) in granted) {
            out += DistanceRecord(start, startOffset, end, endOffset, length(distance), metadata(record, DISTANCE_SUFFIX))
        }
        return out
    }
}
