package io.github.juanluci.aerie;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.os.Handler;
import android.os.Looper;
import android.util.SparseArray;
import android.view.MotionEvent;
import android.view.View;
import android.widget.Toast;

/**
 * Touch controls over the official client, shown only while the player is in a world (the
 * client holds the mouse in relative mode there). Each control is a desktop player's key or
 * mouse button, with the game's default bindings; aerie-loader pushes them into SDL, so the
 * client sees a keyboard and a mouse. Outside a world the view draws nothing and lets touches
 * through, so menus, the inventory and the chat take them as plain taps.
 *
 * Left: a floating stick (W A S D) and sprint. Right: jump, attack (held), use, crouch and
 * interact. Top: pause, map, chat and inventory. Anywhere else, dragging turns the view.
 *
 * Holding "Editar" (top left, by the frame counter) opens the layout editor: drag a control to move it, pinch (a second finger
 * anywhere) or the size buttons to resize it, and set how opaque the controls are. The layout is
 * kept in SharedPreferences, as fractions of the screen so it survives a change of resolution.
 */
public class TouchControls extends View {
    static native boolean nativePlaying();
    static native int nativeFps();
    static native void nativeKey(int scancode, boolean down);
    static native void nativeButton(int button, boolean down);
    static native void nativeLook(float dx, float dy);
    static native void nativeWheel(float dy);

    // SDL scancodes.
    static final int SC_W = 26, SC_A = 4, SC_S = 22, SC_D = 7;
    static final int SC_SPACE = 44, SC_LSHIFT = 225, SC_LCTRL = 224, SC_F = 9, SC_M = 16;
    static final int SC_TAB = 43, SC_ESC = 41, SC_ENTER = 40;

    /** Degrees of view per pixel of drag, in the client's mouse units. */
    static final float LOOK = 0.55f;

    static final int NORMAL = 0, STICK = 1, EDIT = 2;
    static final float MIN_SCALE = 0.5f, MAX_SCALE = 2.2f;
    static final float MIN_OPACITY = 0.15f, MAX_OPACITY = 1f;
    static final long EDIT_HOLD_MS = 500;
    static final String PREFS = "touch_controls";

    /**
     * A control; its default place is `fx`, `fy` (fractions of the view) plus offsets in dp. A
     * layout the player saved overrides it with `px`, `py` (fractions) and `scale`.
     */
    static final class Button {
        final String id, label;
        final int kind;
        final int key;      // scancode, or 0
        final int mouse;    // mouse button, or 0
        final int wheel;    // wheel notches, or 0
        final boolean toggle;
        final float fx, fy, dx, dy, radiusDp;
        float px = Float.NaN, py = Float.NaN, scale = 1f;
        float cx, cy, r;
        boolean down;

        Button(String id, String label, int kind, int key, int mouse, int wheel, boolean toggle,
                float fx, float dx, float fy, float dy, float radiusDp) {
            this.id = id;
            this.label = label;
            this.kind = kind;
            this.key = key;
            this.mouse = mouse;
            this.wheel = wheel;
            this.toggle = toggle;
            this.fx = fx;
            this.dx = dx;
            this.fy = fy;
            this.dy = dy;
            this.radiusDp = radiusDp;
        }

        static Button key(String id, String label, int key, boolean toggle,
                float fx, float dx, float fy, float dy, float radiusDp) {
            return new Button(id, label, NORMAL, key, 0, 0, toggle, fx, dx, fy, dy, radiusDp);
        }

        static Button mouse(String id, String label, int mouse,
                float fx, float dx, float fy, float dy, float radiusDp) {
            return new Button(id, label, NORMAL, 0, mouse, 0, false, fx, dx, fy, dy, radiusDp);
        }

        static Button wheel(String id, String label, int wheel,
                float fx, float dx, float fy, float dy, float radiusDp) {
            return new Button(id, label, NORMAL, 0, 0, wheel, false, fx, dx, fy, dy, radiusDp);
        }

        boolean hit(float x, float y, float minR) {
            float ex = x - cx, ey = y - cy;
            float rr = Math.max(r * 1.15f, minR);
            return ex * ex + ey * ey <= rr * rr;
        }

        void reset() {
            px = Float.NaN;
            py = Float.NaN;
            scale = 1f;
        }
    }

    private final Button stick = new Button("stick", "", STICK, 0, 0, 0, false, 0f, 150, 1f, -130, 64);
    private final Button editButton = new Button("edit", "Editar", EDIT, 0, 0, 0, false, 0f, 160, 0f, 40, 22);

    private final Button[] buttons = {
        Button.key("jump", "Pular", SC_SPACE, false, 1f, -96, 1f, -100, 50),
        Button.mouse("attack", "Atacar", 1, 1f, -216, 1f, -76, 42),
        Button.mouse("use", "Usar", 3, 1f, -96, 1f, -226, 40),
        Button.key("crouch", "Agachar", SC_LCTRL, false, 1f, -208, 1f, -196, 34),
        Button.key("interact", "F", SC_F, false, 1f, -322, 1f, -150, 30),
        Button.key("sprint", "Correr", SC_LSHIFT, true, 0f, 70, 1f, -270, 32),
        Button.key("pause", "II", SC_ESC, false, 0f, 44, 0f, 40, 26),
        Button.key("map", "Mapa", SC_M, false, 1f, -230, 0f, 40, 26),
        Button.key("chat", "Chat", SC_ENTER, false, 1f, -158, 0f, 40, 26),
        Button.key("inventory", "Inv", SC_TAB, false, 1f, -86, 0f, 40, 26),
        Button.wheel("prev", "<", 1, 0.5f, -300, 1f, -34, 24),
        Button.wheel("next", ">", -1, 0.5f, 300, 1f, -34, 24),
        editButton,
        stick,
    };

    /** What each finger (by pointer id) is doing: a Button, STICK_TARGET, LOOK or the hotbar. */
    private final SparseArray<Object> fingers = new SparseArray<>();
    private static final Object STICK_TARGET = new Object();
    private static final Object LOOK_TARGET = new Object();
    private static final Object HOTBAR = new Object();
    private static final Object PANEL = new Object();
    private static final Object PINCH = new Object();
    private final SparseArray<float[]> last = new SparseArray<>();

    private final float dp;
    private float stickX, stickY, knobX, knobY, stickR;
    private boolean stickActive;
    private final boolean[] dirs = new boolean[4]; // W A S D
    private static final int[] DIR_KEYS = { SC_W, SC_A, SC_S, SC_D };

    private boolean playing;
    private int fps;
    private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint ring = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final SharedPreferences prefs;

    /** How opaque the controls are, 0.15 to 1; the default draws them as they always were. */
    private float opacity = 1f;

    // The layout editor.
    private boolean editing;
    private Button selected;
    private float grabX, grabY;           // where on the selected control the finger holds it
    private Button pinched;
    private float pinchStart, pinchScale;
    private int pinchA = -1, pinchB = -1;
    private final RectF rect = new RectF();
    private static final String[] PANEL_ITEMS = {
        "Tam −", "Tam +", "Opac −", "Opac +", "Restaurar", "Pronto"
    };
    private final Runnable enterEdit = this::startEditing;

    public TouchControls(Context context) {
        super(context);
        dp = context.getResources().getDisplayMetrics().density;
        prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
        ring.setStyle(Paint.Style.STROKE);
        ring.setStrokeWidth(2 * dp);
        text.setTextAlign(Paint.Align.CENTER);
        load();
        handler.post(watch);
    }

    /** Follows whether the player is in a world; leaving one lets go of everything held. */
    private final Runnable watch = new Runnable() {
        @Override
        public void run() {
            boolean now;
            try {
                now = nativePlaying();
            } catch (UnsatisfiedLinkError e) {
                now = false;
            }
            int f;
            try {
                f = nativeFps();
            } catch (UnsatisfiedLinkError e) {
                f = 0;
            }
            if (f != fps) {
                fps = f;
                invalidate();
            }
            if (now != playing) {
                playing = now;
                if (!now && !editing) {
                    releaseAll();
                }
                invalidate();
            }
            handler.postDelayed(this, 100);
        }
    };

    // ---- Layout and its storage ----

    private void load() {
        opacity = clamp(prefs.getFloat("opacity", 1f), MIN_OPACITY, MAX_OPACITY);
        for (Button b : buttons) {
            b.px = prefs.getFloat(b.id + ".x", Float.NaN);
            b.py = prefs.getFloat(b.id + ".y", Float.NaN);
            b.scale = clamp(prefs.getFloat(b.id + ".s", 1f), MIN_SCALE, MAX_SCALE);
        }
    }

    private void save() {
        SharedPreferences.Editor e = prefs.edit().clear();
        e.putFloat("opacity", opacity);
        for (Button b : buttons) {
            if (!Float.isNaN(b.px)) {
                e.putFloat(b.id + ".x", b.px);
                e.putFloat(b.id + ".y", b.py);
            }
            if (b.scale != 1f) {
                e.putFloat(b.id + ".s", b.scale);
            }
        }
        e.apply();
    }

    @Override
    protected void onSizeChanged(int w, int h, int ow, int oh) {
        layout();
    }

    private void layout() {
        int w = getWidth(), h = getHeight();
        for (Button b : buttons) {
            place(b, w, h);
        }
        stickR = stick.r;
        restStick();
    }

    private void place(Button b, int w, int h) {
        b.r = b.radiusDp * dp * b.scale;
        if (Float.isNaN(b.px)) {
            b.cx = b.fx * w + b.dx * dp;
            b.cy = b.fy * h + b.dy * dp;
        } else {
            b.cx = b.px * w;
            b.cy = b.py * h;
        }
    }

    private void restStick() {
        stickX = stick.cx;
        stickY = stick.cy;
        knobX = stickX;
        knobY = stickY;
    }

    private static float clamp(float v, float lo, float hi) {
        return v < lo ? lo : v > hi ? hi : v;
    }

    private int alpha(int a) {
        return Math.round(a * opacity);
    }

    // ---- Drawing ----

    @Override
    protected void onDraw(Canvas canvas) {
        // The frame counter, always: in menus too.
        text.setColor(Color.argb(220, 255, 255, 255));
        text.setTextSize(12 * dp);
        text.setTextAlign(Paint.Align.LEFT);
        text.setShadowLayer(2 * dp, 0, 0, Color.BLACK);
        canvas.drawText(fps + " FPS", 84 * dp, 28 * dp, text);
        text.clearShadowLayer();
        text.setTextAlign(Paint.Align.CENTER);
        if (editing) {
            drawEditor(canvas);
            return;
        }
        ring.setColor(Color.argb(alpha(150), 255, 255, 255));
        text.setColor(Color.argb(alpha(220), 255, 255, 255));
        if (!playing) {
            fill.setColor(Color.argb(70, 20, 20, 30));
            ring.setColor(Color.argb(150, 255, 255, 255));
            text.setColor(Color.argb(220, 255, 255, 255));
            canvas.drawCircle(keyboardX(), keyboardY(), 22 * dp, fill);
            canvas.drawCircle(keyboardX(), keyboardY(), 22 * dp, ring);
            text.setTextSize(11 * dp);
            canvas.drawText("Abc", keyboardX(), keyboardY() + 4 * dp, text);
            return;
        }
        for (Button b : buttons) {
            if (b.kind != STICK) {
                drawButton(canvas, b);
            }
        }
        fill.setColor(Color.argb(alpha(50), 20, 20, 30));
        canvas.drawCircle(stickX, stickY, stickR, fill);
        canvas.drawCircle(stickX, stickY, stickR, ring);
        fill.setColor(Color.argb(alpha(stickActive ? 150 : 90), 255, 255, 255));
        canvas.drawCircle(knobX, knobY, stickR * 0.4f, fill);
    }

    private void drawButton(Canvas canvas, Button b) {
        fill.setColor(b.down ? Color.argb(alpha(130), 255, 255, 255) : Color.argb(alpha(60), 20, 20, 30));
        canvas.drawCircle(b.cx, b.cy, b.r, fill);
        canvas.drawCircle(b.cx, b.cy, b.r, ring);
        drawLabel(canvas, b.label, b.cx, b.cy, (b.kind == EDIT ? 10 : 13) * dp * b.scale, b.r * 1.7f);
    }

    /** A label centred on (x, y), shrunk to fit `maxWidth`. */
    private void drawLabel(Canvas canvas, String label, float x, float y, float size, float maxWidth) {
        text.setTextSize(size);
        float w = text.measureText(label);
        if (w > maxWidth && w > 0) {
            size *= maxWidth / w;
            text.setTextSize(size);
        }
        canvas.drawText(label, x, y + size * 0.37f, text);
    }

    private void drawEditor(Canvas canvas) {
        canvas.drawColor(Color.argb(90, 0, 0, 0));
        ring.setColor(Color.argb(alpha(150), 255, 255, 255));
        text.setColor(Color.argb(alpha(220), 255, 255, 255));
        for (Button b : buttons) {
            if (b.kind == STICK) {
                fill.setColor(Color.argb(alpha(50), 20, 20, 30));
                canvas.drawCircle(b.cx, b.cy, b.r, fill);
                canvas.drawCircle(b.cx, b.cy, b.r, ring);
                fill.setColor(Color.argb(alpha(90), 255, 255, 255));
                canvas.drawCircle(b.cx, b.cy, b.r * 0.4f, fill);
            } else {
                drawButton(canvas, b);
            }
        }
        // The selected control, outlined at full strength whatever the opacity.
        if (selected != null) {
            ring.setColor(Color.argb(255, 255, 200, 40));
            ring.setStrokeWidth(3 * dp);
            canvas.drawCircle(selected.cx, selected.cy, selected.r + 4 * dp, ring);
            ring.setStrokeWidth(2 * dp);
        }

        // The panel, in the middle of the screen where no control starts out.
        text.setColor(Color.argb(240, 255, 255, 255));
        for (int i = 0; i < PANEL_ITEMS.length; i++) {
            panelRect(i, rect);
            fill.setColor(i == PANEL_ITEMS.length - 1
                    ? Color.argb(220, 40, 130, 70) : Color.argb(200, 30, 30, 40));
            canvas.drawRoundRect(rect, 8 * dp, 8 * dp, fill);
            drawLabel(canvas, PANEL_ITEMS[i], rect.centerX(), rect.centerY(), 13 * dp, rect.width() - 8 * dp);
        }
        panelRect(0, rect);
        String status = (selected == null ? "Toque num controle para escolher"
                : nameOf(selected) + " · " + Math.round(selected.scale * 100) + "%")
                + " · opacidade " + Math.round(opacity * 100) + "%";
        text.setShadowLayer(2 * dp, 0, 0, Color.BLACK);
        text.setTextSize(12 * dp);
        canvas.drawText(status, getWidth() / 2f, rect.bottom + 22 * dp, text);
        canvas.drawText("Arraste para mover · pinça para redimensionar",
                getWidth() / 2f, rect.top - 12 * dp, text);
        text.clearShadowLayer();
    }

    private static String nameOf(Button b) {
        return b.kind == STICK ? "Direcional" : b.label;
    }

    /** The bounds of panel item `i`: one row centred on the screen. */
    private void panelRect(int i, RectF out) {
        float w = 66 * dp, h = 38 * dp, gap = 6 * dp;
        int n = PANEL_ITEMS.length;
        float total = n * w + (n - 1) * gap;
        float left = (getWidth() - total) / 2f + i * (w + gap);
        float top = getHeight() * 0.40f - h / 2f;
        out.set(left, top, left + w, top + h);
    }

    private int panelItem(float x, float y) {
        for (int i = 0; i < PANEL_ITEMS.length; i++) {
            panelRect(i, rect);
            if (rect.contains(x, y)) {
                return i;
            }
        }
        return -1;
    }

    // ---- Touch ----

    @Override
    public boolean onTouchEvent(MotionEvent e) {
        if (editing) {
            editTouch(e);
            invalidate();
            return true;
        }
        if (!playing && fingers.size() == 0) {
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN && onKeyboardButton(e.getX(), e.getY())) {
                toggleKeyboard();
                return true;
            }
            return false;
        }
        int action = e.getActionMasked();
        int index = e.getActionIndex();
        switch (action) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN:
                down(e.getPointerId(index), e.getX(index), e.getY(index));
                break;
            case MotionEvent.ACTION_MOVE:
                for (int i = 0; i < e.getPointerCount(); i++) {
                    move(e.getPointerId(i), e.getX(i), e.getY(i));
                }
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                up(e.getPointerId(index));
                break;
            case MotionEvent.ACTION_CANCEL:
                releaseAll();
                break;
            default:
                break;
        }
        invalidate();
        return true;
    }

    /** The client's hotbar: nine slots centred at the bottom, in its 1080p layout. */
    private int hotbarSlot(float x, float y) {
        float s = getHeight() / 1080f;
        float slot = 78f * s;
        if (y < getHeight() - 125 * s || y > getHeight() - 35 * s) {
            return 0;
        }
        float first = getWidth() / 2f - 4.5f * slot;
        int i = (int) Math.floor((x - first) / slot);
        return i >= 0 && i < 9 ? i + 1 : 0;
    }

    private boolean onKeyboardButton(float x, float y) {
        float ex = x - keyboardX(), ey = y - keyboardY();
        float r = 30 * dp;
        return ex * ex + ey * ey <= r * r;
    }

    private float keyboardX() {
        return 34 * dp;
    }

    private float keyboardY() {
        return getHeight() - 34 * dp;
    }

    /** Raises or lowers the on-screen keyboard, for a text field in a menu. */
    private void toggleKeyboard() {
        if (org.libsdl.app.SDLActivity.isScreenKeyboardShown()) {
            android.view.inputmethod.InputMethodManager imm =
                    (android.view.inputmethod.InputMethodManager) getContext().getSystemService(
                            Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.hideSoftInputFromWindow(getWindowToken(), 0);
            }
        } else {
            org.libsdl.app.SDLActivity.showTextInput(0, 0, 0, 1, 1);
        }
    }

    /** Whether a finger at (x, y) starts the floating stick: the area around its resting place. */
    private boolean inStickZone(float x, float y) {
        float halfW = Math.max(getWidth() * 0.22f, 2 * stickR);
        float halfH = Math.max(getHeight() * 0.33f, 2 * stickR);
        return Math.abs(x - stick.cx) < halfW && Math.abs(y - stick.cy) < halfH;
    }

    private void down(int id, float x, float y) {
        if (!playing) {
            return;
        }
        int slot = hotbarSlot(x, y);
        if (slot != 0) {
            // Held for a few frames: the client reads keys from its keyboard state each frame,
            // and a press and release in one frame is never seen.
            final int sc = 30 + slot - 1;
            nativeKey(sc, true);
            handler.postDelayed(() -> nativeKey(sc, false), 80);
            fingers.put(id, HOTBAR);
            return;
        }
        for (Button b : buttons) {
            if (b.kind != STICK && b.hit(x, y, 0)) {
                fingers.put(id, b);
                press(b);
                return;
            }
        }
        if (!stickActive && inStickZone(x, y)) {
            fingers.put(id, STICK_TARGET);
            stickActive = true;
            stickX = x;
            stickY = y;
            knobX = x;
            knobY = y;
            return;
        }
        fingers.put(id, LOOK_TARGET);
        last.put(id, new float[] { x, y });
    }

    private void move(int id, float x, float y) {
        Object t = fingers.get(id);
        if (t == STICK_TARGET) {
            float ex = x - stickX, ey = y - stickY;
            float len = (float) Math.sqrt(ex * ex + ey * ey);
            if (len > stickR) {
                ex = ex / len * stickR;
                ey = ey / len * stickR;
            }
            knobX = stickX + ex;
            knobY = stickY + ey;
            float dead = stickR * 0.3f;
            setDirs(ey < -dead, ex < -dead, ey > dead, ex > dead);
        } else if (t == LOOK_TARGET) {
            float[] p = last.get(id);
            if (p != null) {
                nativeLook((x - p[0]) * LOOK, (y - p[1]) * LOOK);
                p[0] = x;
                p[1] = y;
            }
        }
    }

    private void up(int id) {
        Object t = fingers.get(id);
        fingers.remove(id);
        last.remove(id);
        if (t == STICK_TARGET) {
            stickActive = false;
            setDirs(false, false, false, false);
            restStick();
        } else if (t instanceof Button) {
            release((Button) t);
        }
    }

    private void setDirs(boolean w, boolean a, boolean s, boolean d) {
        boolean[] want = { w, a, s, d };
        for (int i = 0; i < 4; i++) {
            if (dirs[i] != want[i]) {
                dirs[i] = want[i];
                nativeKey(DIR_KEYS[i], want[i]);
            }
        }
    }

    private void press(Button b) {
        if (b.kind == EDIT) {
            b.down = true;
            handler.postDelayed(enterEdit, EDIT_HOLD_MS);
            return;
        }
        if (b.wheel != 0) {
            nativeWheel(b.wheel);
            b.down = true;
            return;
        }
        if (b.toggle) {
            b.down = !b.down;
            nativeKey(b.key, b.down);
            return;
        }
        b.down = true;
        if (b.key != 0) {
            nativeKey(b.key, true);
        } else {
            nativeButton(b.mouse, true);
        }
    }

    private void release(Button b) {
        if (b.kind == EDIT) {
            if (b.down) {
                handler.removeCallbacks(enterEdit);
                Toast.makeText(getContext(), "Segure para editar os controles", Toast.LENGTH_SHORT).show();
            }
            b.down = false;
            return;
        }
        if (b.toggle) {
            return;
        }
        if (b.wheel != 0) {
            b.down = false;
            return;
        }
        if (b.down) {
            b.down = false;
            if (b.key != 0) {
                nativeKey(b.key, false);
            } else {
                nativeButton(b.mouse, false);
            }
        }
    }

    /** Lets go of every held key and button (toggles too) and every finger. */
    void releaseAll() {
        handler.removeCallbacks(enterEdit);
        for (Button b : buttons) {
            if (b.down && b.kind == NORMAL && b.wheel == 0) {
                b.down = false;
                if (b.key != 0) {
                    nativeKey(b.key, false);
                } else {
                    nativeButton(b.mouse, false);
                }
            }
            b.down = false;
        }
        fingers.clear();
        last.clear();
        stickActive = false;
        setDirs(false, false, false, false);
        restStick();
        invalidate();
    }

    // ---- The layout editor ----

    private void startEditing() {
        releaseAll();
        editing = true;
        selected = null;
        pinched = null;
        invalidate();
    }

    /** Leaves the editor, keeping the layout. */
    private void stopEditing() {
        save();
        editing = false;
        selected = null;
        pinched = null;
        pinchA = pinchB = -1;
        fingers.clear();
        last.clear();
        invalidate();
    }

    /** Back while editing closes the editor; returns whether it did. */
    boolean onBack() {
        if (!editing) {
            return false;
        }
        stopEditing();
        return true;
    }

    private void editTouch(MotionEvent e) {
        int index = e.getActionIndex();
        int id = e.getPointerId(index);
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN:
                editDown(id, e.getX(index), e.getY(index), e);
                break;
            case MotionEvent.ACTION_MOVE:
                editMove(e);
                break;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                editUp(id);
                break;
            case MotionEvent.ACTION_CANCEL:
                fingers.clear();
                pinched = null;
                pinchA = pinchB = -1;
                save();
                break;
            default:
                break;
        }
    }

    private void editDown(int id, float x, float y, MotionEvent e) {
        // A second finger while one drags a control: pinch that control.
        if (pinched == null) {
            for (int i = 0; i < fingers.size(); i++) {
                Object t = fingers.valueAt(i);
                if (t instanceof Button) {
                    int other = fingers.keyAt(i);
                    int oi = e.findPointerIndex(other);
                    if (oi < 0) {
                        continue;
                    }
                    pinched = (Button) t;
                    pinchA = other;
                    pinchB = id;
                    pinchStart = Math.max(dist(e.getX(oi), e.getY(oi), x, y), 1f);
                    pinchScale = pinched.scale;
                    fingers.put(id, PINCH);
                    return;
                }
            }
        }
        int item = panelItem(x, y);
        if (item >= 0) {
            fingers.put(id, PANEL);
            panelAction(item);
            return;
        }
        float minR = 24 * dp;
        Button hit = null;
        // The last drawn is on top: search from the end, the stick being last of all only
        // because it is the largest.
        for (int i = buttons.length - 1; i >= 0; i--) {
            Button b = buttons[i];
            if (b.kind != STICK && b.hit(x, y, minR)) {
                hit = b;
                break;
            }
        }
        if (hit == null && stick.hit(x, y, minR)) {
            hit = stick;
        }
        if (hit != null) {
            selected = hit;
            grabX = x - hit.cx;
            grabY = y - hit.cy;
            fingers.put(id, hit);
        }
    }

    private void editMove(MotionEvent e) {
        if (pinched != null) {
            int a = e.findPointerIndex(pinchA), b = e.findPointerIndex(pinchB);
            if (a >= 0 && b >= 0) {
                float d = dist(e.getX(a), e.getY(a), e.getX(b), e.getY(b));
                setScale(pinched, pinchScale * d / pinchStart);
            }
            return;
        }
        for (int i = 0; i < e.getPointerCount(); i++) {
            Object t = fingers.get(e.getPointerId(i));
            if (t instanceof Button) {
                Button b = (Button) t;
                moveTo(b, e.getX(i) - grabX, e.getY(i) - grabY);
            }
        }
    }

    private void editUp(int id) {
        Object t = fingers.get(id);
        fingers.remove(id);
        if (id == pinchA || id == pinchB) {
            // The pinch is over; the finger left behind does nothing until it is lifted, so the
            // control does not jump to it.
            pinched = null;
            pinchA = pinchB = -1;
            fingers.clear();
        }
        if (t instanceof Button || t == PINCH) {
            save();
        }
    }

    private void panelAction(int item) {
        switch (item) {
            case 0:
            case 1:
                if (selected == null) {
                    Toast.makeText(getContext(), "Toque num controle primeiro", Toast.LENGTH_SHORT).show();
                } else {
                    setScale(selected, selected.scale + (item == 0 ? -0.1f : 0.1f));
                }
                break;
            case 2:
            case 3:
                opacity = clamp(opacity + (item == 2 ? -0.1f : 0.1f), MIN_OPACITY, MAX_OPACITY);
                break;
            case 4:
                for (Button b : buttons) {
                    b.reset();
                }
                opacity = 1f;
                layout();
                break;
            case 5:
                stopEditing();
                return;
            default:
                break;
        }
        save();
    }

    private void setScale(Button b, float s) {
        b.scale = clamp(Math.round(s * 100f) / 100f, MIN_SCALE, MAX_SCALE);
        b.r = b.radiusDp * dp * b.scale;
        // Kept on screen as it grows.
        moveTo(b, b.cx, b.cy);
    }

    /** Puts a control's centre at (x, y), kept whole on the screen, and remembers it. */
    private void moveTo(Button b, float x, float y) {
        int w = getWidth(), h = getHeight();
        if (w <= 0 || h <= 0) {
            return;
        }
        float m = Math.min(b.r, Math.min(w, h) / 2f);
        b.cx = clamp(x, m, w - m);
        b.cy = clamp(y, m, h - m);
        b.px = b.cx / w;
        b.py = b.cy / h;
        if (b == stick) {
            stickR = stick.r;
            restStick();
        }
    }

    private static float dist(float ax, float ay, float bx, float by) {
        float x = ax - bx, y = ay - by;
        return (float) Math.sqrt(x * x + y * y);
    }
}
