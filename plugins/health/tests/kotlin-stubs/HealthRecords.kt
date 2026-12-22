@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client.records

import androidx.health.connect.client.records.metadata.Metadata
import androidx.health.connect.client.units.Energy
import androidx.health.connect.client.units.Length
import androidx.health.connect.client.units.Mass
import androidx.health.connect.client.units.Percentage
import java.time.Instant
import java.time.ZoneOffset

interface Record {
    val metadata: Metadata
}

class ExerciseLap(val startTime: Instant, val endTime: Instant, val length: Length? = null)

class ExerciseSegment(val startTime: Instant, val endTime: Instant, val segmentType: Int, val repetitions: Int = 0)

class ExerciseSessionRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    override val metadata: Metadata,
    val exerciseType: Int,
    val title: String? = null,
    val notes: String? = null,
    val segments: List<ExerciseSegment> = emptyList(),
    val laps: List<ExerciseLap> = emptyList(),
) : Record {
    companion object {
        const val EXERCISE_TYPE_OTHER_WORKOUT: Int = 0
        const val EXERCISE_TYPE_BIKING: Int = 8
        const val EXERCISE_TYPE_BIKING_STATIONARY: Int = 9
        const val EXERCISE_TYPE_BOXING: Int = 11
        const val EXERCISE_TYPE_CALISTHENICS: Int = 13
        const val EXERCISE_TYPE_DANCING: Int = 16
        const val EXERCISE_TYPE_ELLIPTICAL: Int = 25
        const val EXERCISE_TYPE_HIGH_INTENSITY_INTERVAL_TRAINING: Int = 36
        const val EXERCISE_TYPE_HIKING: Int = 37
        const val EXERCISE_TYPE_MARTIAL_ARTS: Int = 44
        const val EXERCISE_TYPE_PILATES: Int = 48
        const val EXERCISE_TYPE_ROWING: Int = 53
        const val EXERCISE_TYPE_ROWING_MACHINE: Int = 54
        const val EXERCISE_TYPE_RUNNING: Int = 56
        const val EXERCISE_TYPE_RUNNING_TREADMILL: Int = 57
        const val EXERCISE_TYPE_STAIR_CLIMBING: Int = 68
        const val EXERCISE_TYPE_STAIR_CLIMBING_MACHINE: Int = 69
        const val EXERCISE_TYPE_STRENGTH_TRAINING: Int = 70
        const val EXERCISE_TYPE_STRETCHING: Int = 71
        const val EXERCISE_TYPE_SWIMMING_OPEN_WATER: Int = 73
        const val EXERCISE_TYPE_SWIMMING_POOL: Int = 74
        const val EXERCISE_TYPE_WALKING: Int = 79
        const val EXERCISE_TYPE_WEIGHTLIFTING: Int = 81
        const val EXERCISE_TYPE_YOGA: Int = 83
    }
}

class HeartRateRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    val samples: List<Sample>,
    override val metadata: Metadata,
) : Record {
    class Sample(val time: Instant, val beatsPerMinute: Long)
}

class RestingHeartRateRecord(
    val time: Instant,
    val zoneOffset: ZoneOffset?,
    val beatsPerMinute: Long,
    override val metadata: Metadata,
) : Record

class WeightRecord(val time: Instant, val zoneOffset: ZoneOffset?, val weight: Mass, override val metadata: Metadata) : Record

class BodyFatRecord(
    val time: Instant,
    val zoneOffset: ZoneOffset?,
    val percentage: Percentage,
    override val metadata: Metadata,
) : Record

class HeightRecord(val time: Instant, val zoneOffset: ZoneOffset?, val height: Length, override val metadata: Metadata) : Record

class StepsRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    val count: Long,
    override val metadata: Metadata,
) : Record

class ActiveCaloriesBurnedRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    val energy: Energy,
    override val metadata: Metadata,
) : Record

class DistanceRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    val distance: Length,
    override val metadata: Metadata,
) : Record

class SleepSessionRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    override val metadata: Metadata,
    val title: String? = null,
    val notes: String? = null,
    val stages: List<Stage> = emptyList(),
) : Record {
    class Stage(val startTime: Instant, val endTime: Instant, val stage: Int)

    companion object {
        const val STAGE_TYPE_UNKNOWN: Int = 0
        const val STAGE_TYPE_AWAKE: Int = 1
        const val STAGE_TYPE_SLEEPING: Int = 2
        const val STAGE_TYPE_OUT_OF_BED: Int = 3
        const val STAGE_TYPE_LIGHT: Int = 4
        const val STAGE_TYPE_DEEP: Int = 5
        const val STAGE_TYPE_REM: Int = 6
        const val STAGE_TYPE_AWAKE_IN_BED: Int = 7
    }
}

class MenstruationFlowRecord(
    val time: Instant,
    val zoneOffset: ZoneOffset?,
    override val metadata: Metadata,
    val flow: Int = FLOW_UNKNOWN,
) : Record {
    companion object {
        const val FLOW_UNKNOWN: Int = 0
        const val FLOW_LIGHT: Int = 1
        const val FLOW_MEDIUM: Int = 2
        const val FLOW_HEAVY: Int = 3
    }
}

class MenstruationPeriodRecord(
    val startTime: Instant,
    val startZoneOffset: ZoneOffset?,
    val endTime: Instant,
    val endZoneOffset: ZoneOffset?,
    override val metadata: Metadata,
) : Record
