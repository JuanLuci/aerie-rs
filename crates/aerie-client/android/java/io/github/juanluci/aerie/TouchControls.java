package io.github.juanluci.aerie;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.os.Handler;
import android.os.Looper;
import android.util.SparseArray;
import android.view.MotionEvent;
import android.view.View;

/**
 * Touch controls over the official client, shown only while the player is in a world (the
 * client holds the mouse in relative mode there). Each control is a desktop player's key or
 * mouse button, with the game's default bindings; aerie-loader pushes them into SDL, so the
 * client sees a keyboard and a mouse. Outside a world the view draws nothing and lets touches
 * through, so menus, the inventory and the chat take them as plain taps.
 *
 * Left: a floating stick (W A S D) and sprint. Right: jump, attack (held), use, crouch and
 * interact. Top: pause, map, chat and inventory. Anywhere else, dragging turns the view.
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

    /** A round on-screen button; `x`, `y` are fractions of the view with offsets in dp. */
    static final class Button {
        final String label;
        final int key;      // scancode, or 0
        final int mouse;    // mouse button, or 0
        final int wheel;    // wheel notches, or 0
        final boolean toggle;
        final float fx, fy, dx, dy, radiusDp;
        float cx, cy, r;
        boolean down;

        Button(String label, int key, int mouse, int wheel, boolean toggle,
                float fx, float dx, float fy, float dy, float radiusDp) {
            this.label = label;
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

        boolean hit(float x, float y) {
            float ex = x - cx, ey = y - cy;
            float rr = r * 1.15f;
            return ex * ex + ey * ey <= rr * rr;
        }
    }

    private final Button[] buttons = {
        new Button("Pular", SC_SPACE, 0, 0, false, 1f, -96, 1f, -100, 50),
        new Button("Atacar", 0, 1, 0, false, 1f, -216, 1f, -76, 42),
        new Button("Usar", 0, 3, 0, false, 1f, -96, 1f, -226, 40),
        new Button("Agachar", SC_LCTRL, 0, 0, false, 1f, -208, 1f, -196, 34),
        new Button("F", SC_F, 0, 0, false, 1f, -322, 1f, -150, 30),
        new Button("Correr", SC_LSHIFT, 0, 0, true, 0f, 70, 1f, -270, 32),
        new Button("II", SC_ESC, 0, 0, false, 0f, 44, 0f, 40, 26),
        new Button("Mapa", SC_M, 0, 0, false, 1f, -230, 0f, 40, 26),
        new Button("Chat", SC_ENTER, 0, 0, false, 1f, -158, 0f, 40, 26),
        new Button("Inv", SC_TAB, 0, 0, false, 1f, -86, 0f, 40, 26),
        new Button("<", 0, 0, 1, false, 0.5f, -300, 1f, -34, 24),
        new Button(">", 0, 0, -1, false, 0.5f, 300, 1f, -34, 24),
    };

    /** What each finger (by pointer id) is doing: a Button, STICK or LOOK. */
    private final SparseArray<Object> fingers = new SparseArray<>();
    private static final Object STICK = new Object();
    private static final Object LOOK_TARGET = new Object();
    private static final Object HOTBAR = new Object();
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

    public TouchControls(Context context) {
        super(context);
        dp = context.getResources().getDisplayMetrics().density;
        ring.setStyle(Paint.Style.STROKE);
        ring.setStrokeWidth(2 * dp);
        ring.setColor(Color.argb(150, 255, 255, 255));
        text.setColor(Color.argb(220, 255, 255, 255));
        text.setTextAlign(Paint.Align.CENTER);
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
                if (!now) {
                    releaseAll();
                }
                invalidate();
            }
            handler.postDelayed(this, 100);
        }
    };

    @Override
    protected void onSizeChanged(int w, int h, int ow, int oh) {
        for (Button b : buttons) {
            b.cx = b.fx * w + b.dx * dp;
            b.cy = b.fy * h + b.dy * dp;
            b.r = b.radiusDp * dp;
        }
        stickR = 64 * dp;
        restStick();
    }

    private void restStick() {
        stickX = 150 * dp;
        stickY = getHeight() - 130 * dp;
        knobX = stickX;
        knobY = stickY;
    }

    @Override
    protected void onDraw(Canvas canvas) {
        // The frame counter, always: in menus too.
        text.setTextSize(12 * dp);
        text.setTextAlign(Paint.Align.LEFT);
        text.setShadowLayer(2 * dp, 0, 0, Color.BLACK);
        canvas.drawText(fps + " FPS", 84 * dp, 28 * dp, text);
        text.clearShadowLayer();
        text.setTextAlign(Paint.Align.CENTER);
        if (!playing) {
            fill.setColor(Color.argb(70, 20, 20, 30));
            canvas.drawCircle(keyboardX(), keyboardY(), 22 * dp, fill);
            canvas.drawCircle(keyboardX(), keyboardY(), 22 * dp, ring);
            text.setTextSize(11 * dp);
            canvas.drawText("Abc", keyboardX(), keyboardY() + 4 * dp, text);
            return;
        }
        text.setTextSize(13 * dp);
        for (Button b : buttons) {
            fill.setColor(b.down ? Color.argb(130, 255, 255, 255) : Color.argb(60, 20, 20, 30));
            canvas.drawCircle(b.cx, b.cy, b.r, fill);
            canvas.drawCircle(b.cx, b.cy, b.r, ring);
            canvas.drawText(b.label, b.cx, b.cy + 5 * dp, text);
        }
        fill.setColor(Color.argb(50, 20, 20, 30));
        canvas.drawCircle(stickX, stickY, stickR, fill);
        canvas.drawCircle(stickX, stickY, stickR, ring);
        fill.setColor(Color.argb(stickActive ? 150 : 90, 255, 255, 255));
        canvas.drawCircle(knobX, knobY, 26 * dp, fill);
    }

    @Override
    public boolean onTouchEvent(MotionEvent e) {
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
            if (b.hit(x, y)) {
                fingers.put(id, b);
                press(b);
                return;
            }
        }
        if (x < getWidth() * 0.4f && y > getHeight() * 0.35f && !stickActive) {
            fingers.put(id, STICK);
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
        if (t == STICK) {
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
        if (t == STICK) {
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
        for (Button b : buttons) {
            if (b.down && b.wheel == 0) {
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
}
