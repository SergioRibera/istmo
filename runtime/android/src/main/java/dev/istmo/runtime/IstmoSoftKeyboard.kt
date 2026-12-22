package dev.istmo.runtime

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Publishes the text typed on the on-screen keyboard as
 * `istmo_plugins::SoftKeyboardEdit`s on the `istmo.soft_keyboard` queue.
 *
 * winit maps only key events on Android and drops `GameActivity`'s text
 * input state, and keyboards such as Gboard deliver letters through that
 * state, so [IstmoGameActivity] hands every change of it here: each one is
 * published as the characters removed from the end of the keyboard's text
 * and the text added there. The editor action ("Done", "Go") is published
 * as a line break, and the text starts empty again each time the keyboard
 * hides ([reset]).
 *
 * One instance per activity: it remembers the text last published. An app
 * with its own `GameActivity` subclass calls [stateChanged],
 * [editorAction] and [reset] the same way.
 */
class IstmoSoftKeyboard {
    /** The keyboard's text as last published. */
    private var typed = ""

    /** Publishes the edit from the last text to [text]. */
    fun stateChanged(text: String?) {
        val now = text ?: ""
        var common = 0
        val shorter = minOf(typed.length, now.length)
        while (common < shorter && typed[common] == now[common]) common += 1
        // Never split a surrogate pair.
        if (common > 0 && Character.isHighSurrogate(typed[common - 1])) common -= 1
        val removed = typed.codePointCount(common, typed.length)
        val added = now.substring(common)
        typed = now
        publish(removed, added)
    }

    /** Publishes the editor action as a line break. */
    fun editorAction() {
        publish(0, "\n")
    }

    /** Forgets the text: the keyboard starts from an empty text next time. */
    fun reset() {
        typed = ""
    }

    companion object {
        /** Mirrors `istmo_plugins::SOFT_KEYBOARD_CHANNEL`. */
        const val SOFT_KEYBOARD_CHANNEL = "istmo.soft_keyboard"

        /** Mirrors `istmo_plugins::DEFAULT_SOFT_KEYBOARD_CAPACITY`. */
        const val SOFT_KEYBOARD_CAPACITY = 256

        /** Publishes one edit; an edit changing nothing is skipped. */
        @JvmStatic
        fun publish(removed: Int, added: String) {
            if (removed == 0 && added.isEmpty()) return
            IstmoRuntime.publishEarlyQueue(SOFT_KEYBOARD_CHANNEL, SOFT_KEYBOARD_CAPACITY, encode(removed, added))
        }

        /**
         * `istmo_plugins::SoftKeyboardEdit { removed, added }` in its wire
         * layout: a little-endian `u32`, then the text in UTF-8.
         */
        @JvmStatic
        fun encode(removed: Int, added: String): ByteArray {
            val text = added.toByteArray(Charsets.UTF_8)
            return ByteBuffer.allocate(4 + text.size)
                .order(ByteOrder.LITTLE_ENDIAN)
                .putInt(removed)
                .put(text)
                .array()
        }
    }
}
