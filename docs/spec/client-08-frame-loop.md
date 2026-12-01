# Client 08 · Game session, modules and the frame loop

How the official client organises a game session and what it runs each
frame, in what order. This is the skeleton the rest of the client specs
hang on. Written from studying the official client; no code.

## The game session and its modules

When the player joins a world the client creates one game session
object. It owns the chat, notifications, hit detection, voice, the packet
handler, the scene renderer, two scene views (the main camera view and
the sun-shadow view) and the post-effect renderer, plus a list of
**modules**. Modules are created once, in this order:

1. Time
2. Audio
3. Map (chunks, meshing, the block grid around the player)
4. Item library
5. Character controller (the local player's movement)
6. Camera
7. Entity store (every entity, including the local player)
8. Collision
9. Network
10. Movement sounds
11. Inventory
12. Interaction (targeting, interaction chains, block outline)
13. Builder tools
14. Machinima
15. FX
16. Trails
17. Beams
18. Weather
19. Screen effects
20. Particle systems
21. Ambience FX
22. Damage effects (screen feedback when hurt)
23. Sleep
24. Client features
25. HUD
26. Portal escalation effect
27. Debug commands
28. Debug status bar
29. Profiling
30. FPS overlay (and the audio debugger)
31. Interface render preview
32. World map
33. Debug display

After the modules the session creates the trigger-volume and point gizmo
renderers. Modules share no common per-frame entry point: the session
calls each module's tick, pre-update, update and draw steps by name, in
the fixed order below. A module's only common behaviour is disposal.

## The frame

Each displayed frame, while in game:

1. Finish queued work from other threads, then reset the per-frame draw
   call and triangle counters (the previous frame's values go to the FPS
   overlay).
2. **New frame** (below), with the frame time scaled by the session's
   time scale.
3. **Render**: clear colour to opaque black and clear depth. If the
   new-frame step produced scene data (it does whenever the world is
   loaded and the client is rendering): enable depth testing with depth
   writes, draw the world (client-10), disable blending, set the full
   viewport, run post-processing. Then, in every case, disable depth
   testing, enable blending and draw the full-screen screen effects.
4. Draw the 2D interface on top: premultiplied-style blending (colour
   src-alpha / one-minus-src-alpha, alpha one / one-minus-src-alpha),
   depth test on, depth cleared, then the in-game UI layers.

Outside the game (menus, loading) only the 2D interface is drawn.

### New frame

1. Count the frame; add the frame time to the session clock unless the
   game is paused; remember the frame time.
2. While the world is still loading, upload finished chunk meshes and
   show the loading progress (the share of required chunks that are
   ready); the session leaves loading when all of them are ready or
   after 30 seconds, whichever comes first.
3. Upload finished chunk meshes to the GPU.
4. Prepare entities (spawn and remove what the network delivered).
5. **Fixed ticks.** Add the frame time to an accumulator, capped at
   1/12 s. While the accumulator holds at least one tick (1/60 s), run
   the module ticks once and subtract a tick. So the game logic runs at
   a fixed 60 ticks per second, at most 5 ticks per frame; slower frames
   drop time instead of spiralling.
6. Interpolation alpha = accumulator / tick length, at most 1. It is
   passed to the pre-update step so movement between ticks is smooth.
7. Module pre-update.
8. Prepare chunks (pick chunks to mesh and remesh).
9. If rendering: gather the visible chunks into the main view, sort them,
   prepare them for drawing, run early animation, set up occlusion
   culling.
10. Module update.
11. If rendering: update the scene data (below) and mark the frame as
    having scene data.

### What each step receives

- Ticks take no time argument: a tick is always 1/60 s. The FPS overlay's
  tick is the exception and gets the frame time.
- In the pre-update, the time module, the camera and interaction get the
  frame time; the entity store gets the frame time, the interpolation
  alpha and the paused flag; the map and the character controller get
  the alpha; lights and particles get the camera position; inventory
  gets nothing.
- Every module update gets the frame time, except voice, which gets the
  camera position and orientation.
- Entity interpolation (in the tick) belongs to the entity store.

### Module ticks (60 per second)

In order: time; entity interpolation; map; character controller (not
when paused); interaction (sends the queued interaction-chain syncs as
one packet); network (sends the player's movement, client-17); machinima; debug status bar; FPS overlay.

### Module pre-update (once per frame, with the interpolation alpha)

In order: time; inventory; entity store (with the alpha); map;
character controller and camera (not when paused); lights near the
camera; interaction (targeting and the block outline, client-05);
particle systems near the camera.

### Module update (once per frame)

In order: audio; map and entity store (not when paused); beams;
machinima playback; ambience FX; builder tools; trigger-volume gizmos;
weather; screen effects, damage effects and portal escalation (not
when paused); profiling; audio debugger; sleep; interface render
preview; world map; the character controller's late update; movement
sounds; voice (with the camera position and orientation); a final audio
update (listener position).

### Scene data

Built after the module update, before rendering:

- chunks for the sun-shadow view (when shadows are on), at most 2000;
- animated chunks;
- entities for the main view and, with shadows, for the shadow view,
  each list sorted;
- FX: update, gather, simulate particles;
- animation;
- entities prepared for drawing;
- shadow cascades;
- point lights;
- clustered lighting: clear, cluster, refine, fill the light grid;
- upload of per-frame data to the GPU, FX prepared for drawing.

## Render order

The world draw (client-10) runs, in order:

1. occlusion query results;
2. sun occlusion analysis (when enabled);
3. reflection mip chain;
4. shadow map;
5. first-person items;
6. opaque world near (including animated blocks), opaque world far;
7. entities;
8. linear depth, depth downsamples, edge detection;
9. deferred sun shadow, SSAO, blur of both;
10. point lights (full or low resolution, then mixed);
11. apply deferred lighting;
12. opaque particles;
13. sky and weather (sun, moon, clouds, precipitation);
14. alpha-blended world;
15. transparency with order-independent transparency (prepass, then
    accumulation at quarter, half or full resolution, then composite);
16. world text; distortion.

Post-processing: depth of field, bloom, combine with FXAA, TAA, blur.
Then the screen effects.

## What our client needs

- Keep game logic (movement, interaction syncs, entity interpolation) on
  the same fixed 60 Hz tick with the 1/12 s cap, and render with the
  interpolation alpha. Logic that runs per frame instead of per tick
  drifts from the official client's timing.
- Send interaction syncs from the tick, batched, not from input events.
- Follow the module order above when two systems depend on each other
  (for example, the camera updates after the character controller and
  before targeting).
