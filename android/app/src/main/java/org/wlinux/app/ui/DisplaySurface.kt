package org.wlinux.app.ui

import android.annotation.SuppressLint
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Rect
import android.os.Build
import android.text.InputType
import android.view.ActionMode
import android.view.GestureDetector
import android.view.HapticFeedbackConstants
import android.view.InputDevice
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.Menu
import android.view.MenuItem
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.wlinux.app.Native

/** Sends keys and text to the core, applying the extra-keys row's one-shot Ctrl and Alt.
 *  Main thread only. */
class KeySender {
    var ctrl by mutableStateOf(false)
    var alt by mutableStateOf(false)

    private val charMap by lazy { KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD) }

    private fun sticky(): Int =
        (if (ctrl) KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON else 0) or
            (if (alt) KeyEvent.META_ALT_ON or KeyEvent.META_ALT_LEFT_ON else 0)

    /** A hardware or IME key event. Printable characters also go as text (Native.key contract). */
    fun onKey(event: KeyEvent) {
        if (event.action == KeyEvent.ACTION_MULTIPLE) {
            event.characters?.let { text(it) }
            return
        }
        val down = event.action == KeyEvent.ACTION_DOWN
        val meta = event.metaState or sticky()
        Native.key(event.keyCode, down, meta)
        if (KeyEvent.isModifierKey(event.keyCode)) return
        if (down) {
            val c = event.getUnicodeChar(event.metaState)
            val chorded = (meta and (KeyEvent.META_CTRL_MASK or KeyEvent.META_ALT_MASK or KeyEvent.META_META_MASK)) != 0
            // c < 0 is a dead key (COMBINING_ACCENT); < 0x20 and 0x7f are control keys.
            if (!chorded && c >= 0x20 && c != 0x7f) Native.text(String(Character.toChars(c)))
        } else {
            ctrl = false
            alt = false
        }
    }

    fun tap(keyCode: Int) {
        onKey(KeyEvent(KeyEvent.ACTION_DOWN, keyCode))
        onKey(KeyEvent(KeyEvent.ACTION_UP, keyCode))
    }

    /** Committed text. With sticky Ctrl/Alt, one character becomes a key chord (Ctrl+C). */
    fun text(s: String) {
        if (s.isEmpty()) return
        if ((ctrl || alt) && s.length == 1) {
            val events = charMap.getEvents(s.toCharArray())
            if (events != null) {
                events.forEach(::onKey)
                return
            }
        }
        ctrl = false
        alt = false
        Native.text(s)
    }
}

/**
 * The one surface the compositor draws into. Forwards its lifecycle (only once the core
 * is ready), touch, mouse and soft-keyboard input to [Native]. In terminals a long press
 * selects text to copy and a pinch changes the text size.
 */
@SuppressLint("ViewConstructor", "ClickableViewAccessibility")
class DisplaySurface(context: Context, private val keys: KeySender) : SurfaceView(context), SurfaceHolder.Callback {
    private var created = false
    private var attached = false

    /** Set once WlinuxService is Ready: Native ignores a surface attached earlier. */
    var coreReady = false
        set(value) {
            field = value
            attach()
        }

    init {
        holder.addCallback(this)
        isFocusable = true
        isFocusableInTouchMode = true
        // Android 8+ greys the whole focused view after keyboard input otherwise.
        if (Build.VERSION.SDK_INT >= 26) defaultFocusHighlightEnabled = false
        contentDescription = "Linux display"
    }

    private val prefs = context.getSharedPreferences("display", Context.MODE_PRIVATE)

    /** A long press selected text and the finger is still down, selecting more. */
    private var selecting = false
    /** The last touch event's move, again: a finger held above or below the terminal while
     *  selecting goes on scrolling. */
    private var held: () -> Unit = {}
    private val hold = object : Runnable {
        override fun run() {
            if (!selecting) return
            held()
            postDelayed(this, 50)
        }
    }
    /** Copy and paste, while it is open. */
    private var menu: ActionMode? = null

    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onLongPress(e: MotionEvent) {
            menu?.finish()
            selecting = Native.select(e.x, e.y)
            if (!selecting) return
            performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            held = {}
            postDelayed(hold, 50)
        }

        override fun onSingleTapUp(e: MotionEvent): Boolean {
            menu?.finish()
            return true
        }
    })

    private val pinch = ScaleGestureDetector(context, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        private var scale = 1f

        override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
            if (!Native.terminalFocused()) return false
            scale = 1f
            // The first finger may have been down long enough to select.
            selecting = false
            menu?.finish()
            Native.clearSelection()
            return true
        }

        override fun onScale(detector: ScaleGestureDetector): Boolean {
            scale *= detector.scaleFactor
            val step = if (scale > 1.3f) 1 else if (scale < 0.77f) -1 else return true
            scale = 1f
            prefs.edit().putInt(ZOOM, Native.zoomText(prefs.getInt(ZOOM, 0) + step)).apply()
            return true
        }
    }).apply { isQuickScaleEnabled = false }

    private val dpi get() = resources.displayMetrics.densityDpi

    private fun attach() {
        if (!created || attached || !coreReady) return
        val frame = holder.surfaceFrame
        Native.surfaceCreated(holder.surface, frame.width(), frame.height(), dpi)
        Native.zoomText(prefs.getInt(ZOOM, 0))
        attached = true
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        created = true
        attach()
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        if (attached) Native.surfaceChanged(width, height, dpi) else attach()
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        if (attached) Native.surfaceDestroyed()
        attached = false
        created = false
    }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        if (e.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) {
            // Mouse buttons arrive as ACTION_BUTTON_PRESS/RELEASE (onGenericMotionEvent);
            // here only the moves of a drag matter.
            if (e.actionMasked == MotionEvent.ACTION_MOVE) Native.mouse(0, 0, e.x, e.y)
            return true
        }
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> touch(0, e, e.actionIndex)
            MotionEvent.ACTION_MOVE -> {
                for (i in 0 until e.pointerCount) touch(1, e, i)
                val (id, x, y) = Triple(e.getPointerId(0), e.x, e.y)
                held = { Native.touch(1, id, x, y) }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> touch(2, e, e.actionIndex)
            MotionEvent.ACTION_CANCEL -> for (i in 0 until e.pointerCount) touch(2, e, i)
        }
        // After Native: a tap that closes the menu does not open the keyboard.
        gestures.onTouchEvent(e)
        pinch.onTouchEvent(e)
        if (selecting && (e.actionMasked == MotionEvent.ACTION_UP || e.actionMasked == MotionEvent.ACTION_CANCEL)) {
            selecting = false
            showMenu(e.y.toInt())
        }
        return true
    }

    /** Copy and paste, near [y]. Closing it ends the selection. */
    private fun showMenu(y: Int) {
        val clipboard = context.getSystemService(ClipboardManager::class.java)
        menu = startActionMode(object : ActionMode.Callback2() {
            override fun onCreateActionMode(mode: ActionMode, items: Menu): Boolean {
                items.add(0, android.R.id.copy, 0, android.R.string.copy)
                items.add(0, android.R.id.paste, 1, android.R.string.paste)
                items.add(0, android.R.id.selectAll, 2, android.R.string.selectAll)
                return true
            }

            override fun onPrepareActionMode(mode: ActionMode, items: Menu): Boolean {
                items.findItem(android.R.id.copy).isVisible = !Native.selection().isNullOrEmpty()
                items.findItem(android.R.id.paste).isVisible = clipboard.hasPrimaryClip()
                return true
            }

            override fun onActionItemClicked(mode: ActionMode, item: MenuItem): Boolean {
                when (item.itemId) {
                    android.R.id.copy -> clipboard.setPrimaryClip(ClipData.newPlainText("Linux", Native.selection()))
                    android.R.id.paste ->
                        clipboard.primaryClip?.getItemAt(0)?.let { Native.paste(it.coerceToText(context).toString()) }
                    else -> {
                        Native.selectAll()
                        mode.invalidate()
                        return true
                    }
                }
                mode.finish()
                return true
            }

            override fun onDestroyActionMode(mode: ActionMode) {
                menu = null
                Native.clearSelection()
            }

            override fun onGetContentRect(mode: ActionMode, view: View, rect: Rect) {
                val finger = (48 * resources.displayMetrics.density).toInt()
                rect.set(0, (y - finger).coerceAtLeast(0), width, (y + finger).coerceAtMost(height))
            }
        }, ActionMode.TYPE_FLOATING)
    }

    private fun touch(action: Int, e: MotionEvent, i: Int) = Native.touch(action, e.getPointerId(i), e.getX(i), e.getY(i))

    override fun onGenericMotionEvent(e: MotionEvent): Boolean {
        if (!e.isFromSource(InputDevice.SOURCE_CLASS_POINTER)) return super.onGenericMotionEvent(e)
        when (e.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> Native.mouse(0, 0, e.x, e.y)
            MotionEvent.ACTION_BUTTON_PRESS -> Native.mouse(1, button(e.actionButton), e.x, e.y)
            MotionEvent.ACTION_BUTTON_RELEASE -> Native.mouse(2, button(e.actionButton), e.x, e.y)
            // Native.scroll: dy > 0 scrolls down, the opposite of AXIS_VSCROLL. One wheel
            // notch is reported as 1.0: scale it to roughly three text lines of pixels.
            MotionEvent.ACTION_SCROLL -> {
                val step = 48 * resources.displayMetrics.density
                Native.scroll(
                    e.getAxisValue(MotionEvent.AXIS_HSCROLL) * step,
                    -e.getAxisValue(MotionEvent.AXIS_VSCROLL) * step,
                    e.x,
                    e.y,
                )
            }
            else -> return super.onGenericMotionEvent(e)
        }
        return true
    }

    private fun button(b: Int) = when (b) {
        MotionEvent.BUTTON_SECONDARY -> 3
        MotionEvent.BUTTON_TERTIARY -> 2
        else -> 1
    }

    override fun onCheckIsTextEditor() = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        // A terminal-like field: no suggestions or autocorrect, no fullscreen editor.
        // On Xiaomi phones this brings the phone's secure keyboard (Mint Secure Keyboard on the test
        // phone). The user chose that (2026-12-15): with TYPE_NULL, the ordinary Mint Keyboard held
        // each word back until space.
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD or
            InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_ACTION_NONE
        return Connection()
    }

    /** Forwards committed text; key events the IME sends reach DisplayActivity.dispatchKeyEvent. */
    private inner class Connection : BaseInputConnection(this@DisplaySurface, true) {
        override fun commitText(text: CharSequence, newCursorPosition: Int): Boolean {
            super.commitText(text, newCursorPosition)
            flush()
            return true
        }

        override fun finishComposingText(): Boolean {
            super.finishComposingText()
            flush()
            return true
        }

        override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
            // Nothing of ours to delete: the IME means Backspace / Delete.
            if (editable.isNullOrEmpty()) {
                repeat(beforeLength) { keys.tap(KeyEvent.KEYCODE_DEL) }
                repeat(afterLength) { keys.tap(KeyEvent.KEYCODE_FORWARD_DEL) }
                return true
            }
            return super.deleteSurroundingText(beforeLength, afterLength)
        }

        override fun performEditorAction(actionCode: Int): Boolean {
            keys.tap(KeyEvent.KEYCODE_ENTER)
            return true
        }

        private fun flush() {
            val e = editable ?: return
            val s = e.toString()
            e.clear()
            keys.text(s)
        }
    }

    private companion object {
        const val ZOOM = "textZoom"
    }
}
