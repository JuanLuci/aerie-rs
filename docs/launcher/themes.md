# Launcher themes

How players change the look of the Aerie launcher: a short theme code for
colours and glass, and theme packs that restyle everything, layout
included. This is the contract between the launcher and theme authors.
Nothing here is built yet; the screens are in the launcher design canvas.

## Two levels

- **Quick theme.** The settings on the Appearance screen: scene (dawn,
  day, dusk, night), menus (light, dark, match scene), accent colour, glass
  (how see-through panels are), corners (round, soft, sharp) and
  background (Aerie scene or a picture). It is a handful of values and
  can be shared as a theme code.
- **Theme pack.** A `.aerietheme` file: a stylesheet, its fonts, images
  and sounds, and optional replacement for a few short texts. A pack can
  change anything the default look can, including where things sit.

## How the launcher is styled

The launcher is drawn by the game's own wgpu renderer on phone and PC.
Its screens are a small tree of components. Each component has a stable
class name and may have parts and states, the way an HTML element has
classes and pseudo-classes. Styles come from CSS:

- the stylesheet is read with `lightningcss`, which gives typed values;
- layout (flex and grid) is computed by `taffy`;
- style is resolved again only when something changes (theme, state,
  window size), not every frame.

The default look is itself a stylesheet, `default.css`, written against
the same classes and tokens a pack uses. A pack is applied on top of it,
so anything the default does a pack can undo or redo.

The order rules are applied in, last wins:

1. the engine's minimums (below), which no rule can override;
2. `default.css`;
3. the pack's `style.css`;
4. the player's quick theme, as custom properties on `:root` only, and
   only for the tokens the pack lists in `user_tokens`.

## Tokens

Custom properties every stylesheet can use. `default.css` defines them;
a pack may redefine them on `:root` or on any class.

| token | meaning |
|---|---|
| `--accent`, `--accent-ink` | the main action colour and text on it |
| `--ink`, `--ink-2` | text and secondary text |
| `--glass`, `--glass-line` | panel fill and panel edge |
| `--on-scene` | text drawn straight on the background |
| `--radius-scale` | multiplier for corner radii (round 1, soft 0.55, sharp 0.18) |
| `--font-display`, `--font-body` | heading and body font families |
| `--scene` | the scene name, for `[data-scene]` rules |

`--accent-ink` is computed by the engine when the player picks an accent:
dark or light, whichever reads on it.

## Theme code

A quick theme as text, to paste into the Appearance screen:
`aerie1:` followed by base64url (no padding) of a JSON object with the
keys `scene`, `menus`, `accent` (`#rrggbb`), `glass` (0.30 to 0.95),
`corners` and `background` (`scene` or `picture`; a picture is never
put in a code). Unknown keys are ignored, values out of range are
clamped, a code over 512 characters is refused. A code never carries a
stylesheet.

## Pack format

A `.aerietheme` is a zip:

```
theme.toml        required
style.css         required
strings.toml      optional, replacement texts
fonts/  images/  sounds/
```

`theme.toml`:

```toml
aerie_theme = 1                 # contract version, see Versioning
id = "mochi_builds.cloudberry"  # author.name, lower case
name = "Cloudberry"
author = "mochi_builds"
version = "1.2.0"
description = "Soft clouds and round buttons."
user_tokens = ["accent", "glass"]   # quick-theme settings this pack honours
changes = ["colors", "fonts", "layout"]  # shown as chips in the pack list
platforms = ["android", "desktop"]  # where its layout was made for
```

Phone and desktop lay the same components out differently (the desktop
home also shows `.server-list` under the destination card), so a layout
made for one rarely fits the other. A pack covers both by scoping its
layout rules with `[data-platform]` or `@media`. On a platform not in
`platforms`, the launcher applies only the pack's tokens, fonts and
`@font-face` rules and keeps the default layout, and the pack list says
"Made for phone" or "Made for PC". Leaving `platforms` out means both.

Limits, checked on import; a pack that breaks one is refused with the
reason:

- whole pack 20 MB unpacked, at most 500 files;
- images PNG, JPEG or WebP, at most 4096 px on a side;
- fonts TTF, OTF or WOFF2; sounds Ogg or WAV, at most 10 s each;
- every path is relative, has no `..` and no leading `/`, and is not a
  link; names are UTF-8.

Packs are kept unpacked in the app's private storage, one folder per `id`.
Importing a pack with an `id` already installed replaces it after asking.

## The component contract

Classes are grouped by where they appear. A part is a child that exists
only inside its component (`.plate-name` inside `.plate`).

**Everywhere:** `.app`, `.scene` (the background), `.rail`,
`.rail-tab`, `.account`, `.news`, `.page`, `.page-title`, `.panel`,
`.list`, `.row`, `.button`, `.button.primary`, `.segmented`, `.field`,
`.toggle`, `.slider`, `.progress`, `.sheet`, `.toast`.

**Home:** `.home`, `.player`, `.ledge`, `.plate` (`.plate-prev`,
`.plate-next`, `.plate-name`, `.plate-detail`, `.plate-dots`),
`.recent` (`.recent-label`), `.beacon`, `.dest-card` (`.dest-kicker`,
`.dest-name`, `.dest-facts`, `.signal`), `.join`.

**First run:** `.welcome`, `.signin` (`.signin-code`), `.files`
(the size and space check), `.download` (`.download-progress`,
`.download-activity`), `.ready`.

**Servers, profiles, settings:** `.server-list`, `.server-row`,
`.server-detail`, `.server-form`, `.local-world`, `.profile-card`,
`.profile-editor`, `.settings-nav`, `.settings-section`,
`.touch-editor`.

States, as pseudo-classes: `:hover` (PC only), `:pressed`,
`:focus-visible`, `:disabled`, `:selected` (the chosen item in a list,
strip or segmented control), `:current` (the open tab).

Attributes the engine sets, for rules that depend on data:
`[data-screen]` on `.app`, `[data-profile]` on `.app` (the profile's id),
`[data-scene]` on `.app`, `[data-signal="0"…"4"]` on `.signal` and
`.server-row`, `[data-status="online|offline|joining"]` on `.beacon`,
`.dest-card` and `.server-row`, `[data-platform="android|desktop"]` on
`.app`.

A pack can move components only among their siblings (`order`,
`flex-direction`, grid placement) and hide them with `display: none`.
It cannot move a component into another one. These may not be hidden:
`.join`, `.rail`, the Settings `.rail-tab`, `.account`, and anything
inside a protected surface.

## Replacement texts

`strings.toml` may replace short labels, per language, falling back to
the launcher's own text:

```toml
[en]
"join.label" = "Let's go!"
"plate.hint" = "swipe me to switch"
[pt-BR]
"join.label" = "Bora!"
```

Only keys the launcher lists as replaceable are read: button labels,
tab names, section titles and hints. Each is plain text, at most 32
characters. Data is never replaced: server names, player names, sizes,
numbers, errors and warnings always come from the launcher.

## CSS supported in version 1

Anything else is ignored, and the launcher's theme log says which rule
and why.

- **Selectors:** class, compound (`.button.primary`), descendant, child,
  the pseudo-classes above, attribute equals, `:root`. No `:has()`,
  no sibling combinators, no `*` beyond a single level.
- **At-rules:** `@font-face` (sources inside the pack),
  `@keyframes`, `@media` with `min-width`, `max-width`, `min-height`,
  `max-height` and `prefers-reduced-motion`. No `@import`.
- **Values:** `px` (one px is one dp), `%`, `em`, `rem`, `fr`, `vw`,
  `vh`, `calc()`, `var()`, colours as hex, `rgb()`, `hsl()` and
  `color-mix()`, linear and radial gradients, `url()` to a file in the
  pack.
- **Box and layout:** `display` (`flex`, `grid`, `none`), every flex and
  grid property taffy supports, `position` (`relative`, `absolute`),
  `inset` and the four sides, `width`, `height` and their min and max,
  `margin`, `padding`, `gap`, `order`, `overflow` (`visible`, `hidden`),
  `z-index`, `aspect-ratio`.
- **Paint:** `color`, `background` (colour, gradient, image with size and
  position), `border` and its sides, `border-radius`, `box-shadow`,
  `opacity`, `backdrop-filter: blur()`, `clip-path` with `polygon()`,
  `inset()` and `circle()`.
- **Text:** `font-family`, `font-size`, `font-weight`, `font-style`,
  `letter-spacing`, `line-height`, `text-transform`, `text-align`,
  `white-space`, `text-overflow: ellipsis`.
- **Motion:** `transform` (translate, scale, rotate), `transition`,
  `animation`. Under reduced motion the engine stops animations and
  makes transitions instant.
- **Sound:** `--sound-press`, `--sound-join`, `--sound-open` on a class,
  each a `url()` to a sound in the pack.

## Protected surfaces

Some screens always look like Aerie Default, whatever the pack says,
following only light or dark: sign-in, the files and space check, every
error and warning, update confirmations, the keep-theme dialog and the
line saying Aerie is not affiliated with the game's makers. A pack's
rules never match inside them. The point is that a pack cannot hide a
warning or imitate one.

## Engine minimums

Applied after every stylesheet:

- anything the player can press is at least 44 by 44 dp, measured on its
  pressable area;
- text is at least 10 dp;
- `.join` stays inside the screen, at least 88 by 44 dp, with opacity at
  least 0.9;
- at most six blurred panels are drawn at once; the rest get their
  `--glass` colour without blur, which keeps cheap phones smooth;
- at most 32 animations run at once.

When the text and its background in `.join`, `.rail-tab` or
`.dest-name` fall under 3:1 contrast, the pack is marked "low
contrast" in the pack list. It still applies.

## Applying and going back

- Applying a pack shows "Keep <name>?" for 10 seconds. Without an
  answer, the launcher goes back to the previous theme.
- Holding Back (phone) or Shift (PC) while the launcher starts opens it
  with Aerie Default for that run.
- A pack that fails to load, or makes the launcher fail to draw a frame,
  is turned off and the last theme that worked comes back, with a toast
  naming the pack.

## Versioning

`aerie_theme` is the contract version. Within a version, classes,
parts, states, tokens and string keys are only added. Removing or
renaming one needs a new version, and the launcher reads the current and
the previous one. A selector that names something the launcher does not
have simply matches nothing.

## Not decided yet

- Where packs come from besides a file: the catalog, and whether packs
  there are signed by their authors.
- Whether a profile can carry its own theme.
- The full list of replaceable strings and of sounds.
- Whether quick-theme values apply to a pack that lists no
  `user_tokens`: currently they do not.
