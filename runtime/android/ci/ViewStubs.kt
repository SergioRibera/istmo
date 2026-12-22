// `android.view.Window` / `View`, for backends that act on the activity's
// window (haptics, back navigation).
@file:Suppress("UNUSED_PARAMETER", "unused")

package android.view

open class View {
    open fun performHapticFeedback(feedbackConstant: Int): Boolean = false
}

open class Window {
    open fun peekDecorView(): View? = null
}
