package io.github.juanluci.aerie;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;

import org.libsdl.app.SDLActivity;

/**
 * The official Hytale client, run by aerie-loader: SDL's activity (the window, input, audio),
 * in a process of its own (":game" in the manifest), whose native side is libaerie_play.so
 * (crates/aerie-play). Its arguments come from the file AerieActivity names in the intent,
 * written by the app (src/official.rs); the file holds the game session, so it is deleted as
 * soon as it is read.
 */
public class GameActivity extends SDLActivity {
    static final String EXTRA_ARGS = "io.github.juanluci.aerie.ARGS";

    @Override
    protected String[] getLibraries() {
        return new String[] { "c++_shared", "SDL3", "aerie_play" };
    }

    /** Android/media/<package>: readable from any file manager, no permission needed. */
    private File publicDir() {
        File[] dirs = getExternalMediaDirs();
        if (dirs == null || dirs.length == 0 || dirs[0] == null) {
            return null;
        }
        dirs[0].mkdirs();
        return dirs[0].isDirectory() ? dirs[0] : null;
    }

    /** This process's logcat (SDL's and Java's errors, a crash's last words) to official-logcat.txt. */
    private static boolean logcatStarted;

    private void keepLogcat() {
        if (logcatStarted) {
            return;
        }
        logcatStarted = true;
        File dir = publicDir();
        if (dir == null) {
            return;
        }
        try {
            new ProcessBuilder("logcat", "-v", "time", "--pid=" + android.os.Process.myPid())
                    .redirectErrorStream(true)
                    .redirectOutput(new File(dir, "official-logcat.txt"))
                    .start();
        } catch (Exception e) {
            android.util.Log.e("aerie", "official client: no logcat file (" + e + ")");
        }
    }

    @Override
    protected String[] getArguments() {
        keepLogcat();
        String path = getIntent().getStringExtra(EXTRA_ARGS);
        ArrayList<String> args = new ArrayList<>();
        if (path == null) {
            return new String[0];
        }
        File file = new File(path);
        try (BufferedReader r = new BufferedReader(
                new InputStreamReader(new FileInputStream(file), StandardCharsets.UTF_8))) {
            String line;
            File media = publicDir();
            while ((line = r.readLine()) != null) {
                if (line.startsWith("--log=") && media != null) {
                    // Where a file manager reaches it, no adb needed.
                    line = "--log=" + new File(media, "official.log").getPath();
                }
                if (!line.isEmpty()) {
                    args.add(line);
                }
            }
        } catch (Exception e) {
            android.util.Log.e("aerie", "official client: no arguments (" + e + ")");
        }
        file.delete();
        return args.toArray(new String[0]);
    }
}
