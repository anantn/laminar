package `in`.kix.laminar

import android.content.Context
import android.hardware.input.InputManager
import android.os.VibrationEffect
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent

/**
 * Game controllers, up to four, for the computer: `Pad` in core/live/src/game.rs.
 * Buttons, sticks, triggers and rumble. Motion, lights and trigger effects need
 * a real controller to try them with.
 */
class Pads(context: Context) : InputManager.InputDeviceListener {
    private class Pad(val device: InputDevice) {
        val left = axis(MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_BRAKE)
        val right = axis(MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_GAS)
        val across = axis(MotionEvent.AXIS_Z, MotionEvent.AXIS_RX)
        val down = axis(MotionEvent.AXIS_RZ, MotionEvent.AXIS_RY)
        var buttons = 0
        var hat = 0
        // Left stick, right stick (down is positive), then the triggers.
        var axes = FloatArray(6)
        fun axis(vararg any: Int) = any.firstOrNull { device.getMotionRange(it, InputDevice.SOURCE_JOYSTICK) != null }
    }

    private val devices = context.getSystemService(InputManager::class.java)
    private val slots = arrayOfNulls<Pad>(4)

    fun start() {
        devices.registerInputDeviceListener(this, null)
        devices.inputDeviceIds.forEach(::onInputDeviceAdded)
    }
    fun stop() {
        devices.unregisterInputDeviceListener(this)
        slots.forEach { if (it != null) onInputDeviceRemoved(it.device.id) }
    }
    override fun onInputDeviceAdded(id: Int) {
        val device = InputDevice.getDevice(id) ?: return
        // Some fingerprint readers call themselves gamepads, without a stick.
        if (!device.supportsSource(InputDevice.SOURCE_GAMEPAD) || device.getMotionRange(MotionEvent.AXIS_X, InputDevice.SOURCE_JOYSTICK) == null) return
        val slot = slot(id).takeIf { it >= 0 } ?: slots.indexOf(null)
        if (slot >= 0) slots[slot] = Pad(device).also { send(slot, it) }
    }
    override fun onInputDeviceChanged(id: Int) {}
    override fun onInputDeviceRemoved(id: Int) {
        val slot = slot(id)
        if (slot < 0) return
        slots[slot] = null
        Native.pad(slot, 0, 0, 0, FloatArray(6))
    }
    private fun slot(id: Int) = slots.indexOfFirst { it?.device?.id == id }

    /** Nothing stays down on the computer while something else has the controller. */
    fun rest() = slots.forEachIndexed { slot, pad ->
        if (pad != null) {
            pad.buttons = 0
            pad.hat = 0
            pad.axes = FloatArray(6)
            send(slot, pad)
        }
    }

    fun key(e: KeyEvent): Boolean {
        val slot = slot(e.deviceId)
        val pad = slots.getOrNull(slot) ?: return false
        val down = e.action == KeyEvent.ACTION_DOWN
        when (e.keyCode) {
            // Most controllers report these as axes too.
            KeyEvent.KEYCODE_BUTTON_L2 -> if (pad.left == null) pad.axes[4] = if (down) 1f else 0f
            KeyEvent.KEYCODE_BUTTON_R2 -> if (pad.right == null) pad.axes[5] = if (down) 1f else 0f
            else -> {
                val bit = when (e.keyCode) {
                    KeyEvent.KEYCODE_MENU -> 12
                    KeyEvent.KEYCODE_BACK -> 13
                    // A d-pad of keys on a controller Android has no list for.
                    KeyEvent.KEYCODE_UNKNOWN -> if (e.scanCode in 544..547) e.scanCode - 536 else -1
                    else -> buttons.indexOf(e.keyCode)
                }
                if (bit < 0) return false
                pad.buttons = if (down) pad.buttons or (1 shl bit) else pad.buttons and (1 shl bit).inv()
            }
        }
        send(slot, pad)
        return true
    }

    fun move(e: MotionEvent): Boolean {
        val slot = slot(e.deviceId)
        val pad = slots.getOrNull(slot) ?: return false
        if (!e.isFromSource(InputDevice.SOURCE_JOYSTICK) || e.actionMasked != MotionEvent.ACTION_MOVE) return false
        fun at(axis: Int?) = if (axis == null) 0f else e.getAxisValue(axis)
        val (x, y) = at(MotionEvent.AXIS_HAT_X) to at(MotionEvent.AXIS_HAT_Y)
        pad.hat = (if (y < -.5f) 1 shl 8 else 0) or (if (y > .5f) 1 shl 9 else 0) or (if (x < -.5f) 1 shl 10 else 0) or (if (x > .5f) 1 shl 11 else 0)
        pad.axes = floatArrayOf(
            at(MotionEvent.AXIS_X), at(MotionEvent.AXIS_Y), at(pad.across), at(pad.down),
            if (pad.left == null) pad.axes[4] else at(pad.left), if (pad.right == null) pad.axes[5] else at(pad.right),
        )
        send(slot, pad)
        return true
    }

    /** Strength 0 to 255. A long rumble comes in short pieces, each in place of the last. */
    @Suppress("DEPRECATION") // Its successor needs Android 12.
    fun rumble(slot: Int, strength: Int, ms: Int) {
        val motor = slots.getOrNull(slot)?.device?.vibrator ?: return
        if (strength > 0 && ms > 0) motor.vibrate(VibrationEffect.createOneShot(ms.toLong(), strength)) else motor.cancel()
    }

    @Suppress("DEPRECATION")
    private fun send(slot: Int, pad: Pad) {
        val kind = when (pad.device.vendorId to pad.device.productId) {
            0x054c to 0x0ce6, 0x054c to 0x0df2 -> 2
            0x054c to 0x05c4, 0x054c to 0x09cc -> 4
            else -> if (pad.device.vendorId == 0x045e) 1 else 0
        }
        Native.pad(slot, if (pad.device.vibrator.hasVibrator()) 7 else 3, kind, pad.buttons or pad.hat, pad.axes)
    }

    // In the order of Pad's buttons.
    private val buttons = listOf(
        KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_X, KeyEvent.KEYCODE_BUTTON_Y,
        KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_BUTTON_R1, KeyEvent.KEYCODE_BUTTON_THUMBL, KeyEvent.KEYCODE_BUTTON_THUMBR,
        KeyEvent.KEYCODE_DPAD_UP, KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_DPAD_RIGHT,
        KeyEvent.KEYCODE_BUTTON_START, KeyEvent.KEYCODE_BUTTON_SELECT, KeyEvent.KEYCODE_BUTTON_MODE,
    )
}
