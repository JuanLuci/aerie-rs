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

    @Override
    protected String[] getArguments() {
        String path = getIntent().getStringExtra(EXTRA_ARGS);
        ArrayList<String> args = new ArrayList<>();
        if (path == null) {
            return new String[0];
        }
        File file = new File(path);
        try (BufferedReader r = new BufferedReader(
                new InputStreamReader(new FileInputStream(file), StandardCharsets.UTF_8))) {
            String line;
            while ((line = r.readLine()) != null) {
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
