@file:Suppress("UNUSED_PARAMETER", "unused")

package androidx.health.connect.client.units

class Mass private constructor(val inGrams: Double) {
    companion object {
        fun grams(value: Double): Mass = Mass(value)
    }
}

class Length private constructor(val inMeters: Double) {
    companion object {
        fun meters(value: Double): Length = Length(value)
    }
}

class Energy private constructor(val inJoules: Double) {
    companion object {
        fun joules(value: Double): Energy = Energy(value)
    }
}

class Percentage(val value: Double)
