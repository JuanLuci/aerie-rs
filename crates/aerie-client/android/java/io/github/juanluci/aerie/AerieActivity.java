package io.github.juanluci.aerie;

import android.Manifest;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.InputMethodManager;

/**
 * The app's activity: a NativeActivity (the Rust library draws and runs the game) with what only
 * Java can do: open a link, the clipboard, the soft keyboard (TextMirror), the window insets,
 * the foreground service (WorkService) and the startup check (StartupRecovery). The Rust side
 * calls the public methods through JNI (src/platform.rs); the natives here and in TextMirror
 * are implemented in src/android.rs.
 *
 * Adapted from the MIT snapshot's StarlingActivity (see THIRD_PARTY_NOTICES.md), reduced to
 * these jobs.
 */
public class AerieActivity extends NativeActivity {
    /** The keyboard's height in window pixels, 0 when it is hidden. */
    private static native void onImeHeight(int pixels);

    /** How far the system bars and the camera cutout reach into the window from each edge, in
     *  window pixels (all 0 when none does). */
    private static native void onSafeInsets(int left, int top, int right, int bottom);

    private static final String PREFS = "aerie";
    private static final String ASKED_NOTIFICATIONS = "asked_notifications";

    private ClipboardManager clipboard;
    /** The editor behind the keyboard (TextMirror), made the first time the game asks for it. */
    private TextMirror mirror;
    /** Interrupted starts before this one, see StartupRecovery. */
    private int failures;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        failures = StartupRecovery.failures(this);
        StartupRecovery.begin(this, failures);
        // Loaded here, by this class loader, so the natives above resolve; NativeActivity then
        // loads the same library again (the same handle) and runs android_main.
        System.loadLibrary("aerie_client");
        super.onCreate(savedInstanceState);
        // Made here, on the UI thread: the game reads and writes it from its own.
        clipboard = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if (Build.VERSION.SDK_INT >= 28) {
            WindowManager.LayoutParams attributes = getWindow().getAttributes();
            attributes.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(attributes);
        }
        getWindow().getDecorView().setOnApplyWindowInsetsListener(
                new View.OnApplyWindowInsetsListener() {
                    @Override
                    public WindowInsets onApplyWindowInsets(View view, WindowInsets insets) {
                        reportInsets(insets);
                        if (Build.VERSION.SDK_INT >= 30
                                && (insets.isVisible(WindowInsets.Type.navigationBars())
                                        || insets.isVisible(WindowInsets.Type.statusBars()))) {
                            // The keyboard brings the bars back, and they stayed after it went.
                            view.post(new Runnable() {
                                @Override
                                public void run() {
                                    hideSystemBars();
                                }
                            });
                        }
                        return view.onApplyWindowInsets(insets);
                    }
                });
        hideSystemBars();
    }

    /** The keyboard's height and the safe margins, to the game. */
    @SuppressWarnings("deprecation")
    private void reportInsets(WindowInsets insets) {
        int left = 0, top = 0, right = 0, bottom = 0;
        int ime = 0;
        if (Build.VERSION.SDK_INT >= 30) {
            android.graphics.Insets safe = insets.getInsets(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            left = safe.left;
            top = safe.top;
            right = safe.right;
            bottom = safe.bottom;
            ime = insets.getInsets(WindowInsets.Type.ime()).bottom;
        } else {
            if (Build.VERSION.SDK_INT >= 28 && insets.getDisplayCutout() != null) {
                left = insets.getDisplayCutout().getSafeInsetLeft();
                top = insets.getDisplayCutout().getSafeInsetTop();
                right = insets.getDisplayCutout().getSafeInsetRight();
                bottom = insets.getDisplayCutout().getSafeInsetBottom();
            }
            // Before Android 11 the keyboard shows as the system window inset's bottom.
            ime = Math.max(0, insets.getSystemWindowInsetBottom() - bottom);
        }
        try {
            onSafeInsets(left, top, right, bottom);
            onImeHeight(ime);
        } catch (UnsatisfiedLinkError e) {
            // The library is not loaded: nothing to tell.
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            hideSystemBars();
        }
    }

    @Override
    protected void onDestroy() {
        // android_main runs once per process: after the activity goes, a start needs a new one.
        android.os.Process.killProcess(android.os.Process.myPid());
        super.onDestroy();
    }

    /** The game drew its first frame: the start was not interrupted. */
    public void firstFrame() {
        StartupRecovery.shown(this);
    }

    /** How many starts in a row were interrupted before this one (0 normally). */
    public int startupFailures() {
        return failures;
    }

    /**
     * Keeps the process in the foreground (WorkService) while the game waits for `reason` (the
     * sign-in in the browser, a download), with `line` in its notification; `on` false lets that
     * reason go. The notification permission is asked once, the first time.
     */
    public void keepWorking(final String reason, final String line, final boolean on) {
        if (on) {
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    askNotifications();
                }
            });
        }
        WorkService.hold(this, reason, line, on);
    }

    private void askNotifications() {
        if (Build.VERSION.SDK_INT < 33
                || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        == PackageManager.PERMISSION_GRANTED) {
            return;
        }
        SharedPreferences prefs = getSharedPreferences(PREFS, MODE_PRIVATE);
        if (prefs.getBoolean(ASKED_NOTIFICATIONS, false)) {
            return;
        }
        prefs.edit().putBoolean(ASKED_NOTIFICATIONS, true).apply();
        // The service runs without it; only its line in the shade needs it.
        requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, 1);
    }

    /** Starts the official client (GameActivity, its own process) with the arguments in `args`. */
    public void startOfficial(String args) {
        Intent intent = new Intent(this, GameActivity.class);
        intent.putExtra(GameActivity.EXTRA_ARGS, args);
        runOnUiThread(() -> startActivity(intent));
    }

    /** The system's browser on a web page; false where none can. */
    public boolean openLink(String url) {
        if (!(url.startsWith("https://") || url.startsWith("http://"))) {
            return false;
        }
        Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        try {
            startActivity(intent);
            return true;
        } catch (ActivityNotFoundException | SecurityException e) {
            return false;
        }
    }

    /** `text` on the clipboard. */
    public boolean copyText(String text) {
        if (clipboard == null) {
            return false;
        }
        clipboard.setPrimaryClip(ClipData.newPlainText("Aerie", text));
        return true;
    }

    /**
     * The game's text field in the keyboard's editor, which takes the focus and shows the
     * keyboard (TextMirror.update says what the numbers are).
     */
    public void showTextMirror(final String text, final int cursor, final int anchor,
            final int maxLength, final int flags, final int generation) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                if (mirror == null) {
                    mirror = new TextMirror(AerieActivity.this);
                    addContentView(mirror, new ViewGroup.LayoutParams(1, 1));
                }
                mirror.show(text, cursor, anchor, maxLength, flags, generation);
            }
        });
    }

    /** The game changed its field itself (a character it refused): the editor follows. */
    public void updateTextMirror(final String text, final int cursor, final int anchor,
            final int maxLength, final int flags, final int generation) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                if (mirror != null) {
                    mirror.update(text, cursor, anchor, maxLength, flags, generation);
                }
            }
        });
    }

    /** The keyboard and its editor put away. */
    public void hideTextMirror() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                if (mirror != null) {
                    mirror.hide();
                }
                View game = getWindow().getDecorView();
                game.setFocusableInTouchMode(true);
                game.requestFocus();
                InputMethodManager keyboard =
                        (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
                if (keyboard != null) {
                    keyboard.hideSoftInputFromWindow(game.getWindowToken(), 0);
                }
            }
        });
    }

    @SuppressWarnings("deprecation")
    private void hideSystemBars() {
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.systemBars());
                controller.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            }
        } else {
            getWindow().getDecorView().setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        }
    }
}
