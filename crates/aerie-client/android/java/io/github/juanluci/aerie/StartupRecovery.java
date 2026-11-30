package io.github.juanluci.aerie;

import android.content.Context;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;

/**
 * Notices a start that never reached the first frame (a crash in the native library, the system
 * killing the app while it loaded). A counter file is written before the native library loads and
 * deleted once the first frame is drawn; finding it at the next start means the last start was
 * interrupted, and its value says how many in a row. The Rust side reads the count
 * (AerieActivity.startupFailures) to say so on screen and to leave out what it can.
 *
 * Adapted from the MIT snapshot's StartupRecovery (see THIRD_PARTY_NOTICES.md): that one also
 * reads a performance session file; Aerie has none yet, so the marker alone is used.
 */
final class StartupRecovery {
    private static File marker(Context context) {
        return new File(context.getFilesDir(), "aerie-starting");
    }

    /** The interrupted starts in a row before this one (0 for a clean last start). */
    static int failures(Context context) {
        try (FileInputStream in = new FileInputStream(marker(context))) {
            byte[] data = new byte[8];
            int n = in.read(data);
            if (n <= 0) {
                return 1;
            }
            return Math.max(1, Math.min(99, Integer.parseInt(new String(data, 0, n, "UTF-8").trim())));
        } catch (java.io.FileNotFoundException e) {
            return 0;
        } catch (Exception e) {
            return 1;
        }
    }

    /** Records this attempt; `previous` is what failures() said before it. */
    static void begin(Context context, int previous) {
        try (FileOutputStream out = new FileOutputStream(marker(context))) {
            out.write(Integer.toString(previous + 1).getBytes("UTF-8"));
        } catch (java.io.IOException error) {
            android.util.Log.w("aerie", "Cannot record startup", error);
        }
    }

    /** The first frame was drawn: this start is not interrupted. */
    static void shown(Context context) {
        marker(context).delete();
    }
}
