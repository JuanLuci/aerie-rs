# 36 - World time

How the official server keeps the world clock, what it sends clients about
it and the commands that change it. In prose: the reference was read,
nothing is copied. Light (sky and block light in chunks) is a separate part
of issue #28 and is not covered here (see "Not done yet").

## What the official server does

**Game time.** One instant per world, counted from 0001-01-01 00:00 UTC in
seconds and nanoseconds. A fresh world starts at 05:30 of the first day. The
world's saved settings keep it (the file holds the instant, a paused flag
and optional overrides of the day and night lengths).

**How it advances.** Every world tick, unless the world's time is paused,
the clock moves by the tick's duration (the measured time since the last
tick, in single precision, scaled by the tick dilation below) converted
from real time to game time. A game day is the 24 hours of a calendar day
but its two halves pass at different speeds: the length of the day part
(`DaytimeDurationSeconds`, default 1728) and of the night part
(`NighttimeDurationSeconds`, default 1151 in the built-in configuration,
1152 in the shipped gameplay configuration) are real seconds, and the
fractions of the game day they cover are 0.6 and (almost) 0.4. Sunrise is
half the night part into the day: the day part runs from 04:48 to 19:12.
So the clock runs about 30 game seconds per real second at both times and a
game day lasts 2880 real seconds. The advance is computed in double
precision from where the clock is in the real-time cycle, truncated to
whole nanoseconds, and the clock wraps around at the ends of its range.
The sum of the two parts' seconds is one second short of a day (the day
part is the integer part of 0.6 of the day's seconds in single precision,
the night part likewise of 0.39999998), which the rates carry.

**What it sends.**

- To a joining player, with the world settings: the time settings
  (`UpdateTimeSettings`: day length, night length, number of moon phases,
  paused) and then the game time (`UpdateTime`), and before them the tick
  dilation (`SetTimeDilation`, 1.0 by default).
- Once per second of scaled tick time, to every player, the game time. The
  second is counted on the sum of the (scaled) tick durations in single
  precision, so the packets come about 30-31 ticks apart; they are not sent
  while the time is paused.
- At the start of every tick the settings are compared with the ones last
  sent; when they differ (the gameplay configuration was switched, or the
  pause changed) the settings go to every player, and when the pause
  changed, the game time follows at once, before the tick moves the clock.
- When a command sets the time, the new game time goes to every player
  immediately, before the command's reply.

**Tick dilation.** The world's tick duration is multiplied by a factor
(default 1) before everything in the tick uses it, so it speeds up or slows
down everything, the clock included. The periodic time packet is counted in
scaled time, so at factor 2 it comes every half second.

**Derived values** (used by things that read the clock): the hour; the day
progress (second of the day over 86400); the scaled day time (0 to 0.25
over the first half of the night part, 0.25 to 0.75 over the day part,
0.75 to 1 over the second half); the moon phase: the day of the year
(starting at 1) minus 1, modulo the number of phases (5), where the
morning half of a day (before 12:00) still shows the previous day's phase;
the sunlight factor and the sun direction (the sky, with table sine).

**Commands** (`/time`, alias `/daytime`, for world editors; `dilation` for
admins):

| command | does |
|---|---|
| `/time` | tells the time (`server.commands.time.infoUnpaused`, or `…time.info` when paused): `worldName`, `time` (ISO text of the instant), `dayOfWeek`, `weekOfMonth`, `weekOfYear`, `dayOfYear`, `moonPhase` (all with an ordinal suffix: 1st, 2nd, 3rd, 11th, 12th) |
| `/time HOUR`, `/time set HOUR` | sets the hour of the day, 0 to 24 (a float; a bad word, a number below 0 or above 24 fail) and answers `…time.set` |
| `/time dawn|midday|dusk|midnight`, also under `set` (aliases: dawn = `day`, `morning`; midday = `noon`; dusk = `night`) | sets the start of that period and answers `…time.setPeriod.NAME`; dawn and dusk are half the night part away from midday |
| `/time pause` (alias `stop`) | toggles the pause: `server.commands.pausetime.timeInfo` / `…timeInfoResumed` (`worldName`, `time`) |
| `/time dilation F` | sets the tick factor (above 0.01 and at most 4), sends `SetTimeDilation` to every player and answers `…time.dilation.set.success` (`timeDilation` as a double) |
| `/world settings timepaused [set VALUE \| reset]` | the same pause as a world setting, with the usual setting replies (display name `…timepaused.name`) |

Setting an hour moves to that time of the day on the current day, or on the
next one when it is already past. The hour is a single-precision float
divided by 24 in single precision, then scaled to nanoseconds in double
precision and truncated, so `5` becomes 04:59:59.999570846 and `5.5`
05:30:00.000429153; the periods are computed the same way (dawn is
04:47:59.998970031, dusk 19:12:00.001029968, midday and midnight are exact).
The ISO text of an instant has the seconds always, and the fraction only
when not zero, in groups of three digits (3, 6 or 9).

A failed check answers with a plain text line `\tFAIL: Must be …` (`greater
than or equal to 0.0`, `less than or equal to 24.0`, `greater than 0.01`,
`less than or equal to 4.0`); a word that is not a number answers
`server.commands.parsing.argtype.float.fail`.

## In Aerie

- `worldtime.rs` is the clock: the same advance formula and rounding, the
  one-second packet counter, the settings comparison and the day, hour,
  scaled day time and moon phase queries, the calendar (proleptic Gregorian)
  and the ISO text. `world/time.rs` connects it to the hub: the tick
  (`Hub::time_step`, before everything else in the tick, as the old time
  settings step was), the dilation of the tick (`dt` is scaled once at the
  start of the world tick), the join data (settings with the pause, the
  game time and the dilation, in `join.rs`) and the commands.
- The command tree (`commands.rs`) has `time` with its sub-commands,
  variants and aliases, so usage and `/help` follow the official tree; two
  argument kinds, an hour and a dilation, carry their range checks.
- A fresh world starts at 05:30 of the first day. (Before this spec Aerie
  sent noon.) The time settings are the gameplay configuration's with the
  world's pause; the clock reads the lengths every tick, so switching the
  gameplay configuration changes the clock's speed at once and tells
  players, as the official server does.

## Not done yet

- The clock is not saved: a restarted world starts at 05:30 again (the
  official server saves the instant, the pause and the overrides).
- The overrides of the day and night lengths in the world's own settings
  (no command sets them) and the time interpolation that trigger volumes
  and portals use (`startDayTimeInterpolation`) are not there. Sleeping in
  a bed, which sets the time, is not there either (beds are not).
- `/world config pausetime` (the same toggle under another command) is not
  in the command tree.
- Nothing reads the clock yet (creature spawning, M4).
- The sunlight factor and the sun direction are written (spec 38) but
  not compared: nothing on the wire shows them.

## Checked against the official server

`tools/diff/time.txt` run on both servers at once with the probe and read
with `tools/diff/time.py` (its header says how). Result: every command
reply, the time packets each command causes (set, periods, pause and
resume: settings, then the time as it stood), the settings packets, the
dilation packets and the failure texts are the same, with the game time
made relative to the run's first packet. What differs is only what depends
on when the ticks fall: the clock value at the moment of a pause, and
whether a periodic packet lands right next to a command. The periodic
packets: 57 to 59 per minute on both servers, about 30.2 to 30.6 game
seconds apart. Dilation 2 halves the interval between packets on both.
The usage and wrong-word replies of `/time` (`set` with nothing,
`dilation` with nothing, an unknown word, extra words, bad numbers,
`1e1`, `12.25f`, `NaN`) were compared packet by packet and are the same
(the calendar fields of the info line differ with the clock's start day).
Not compared: `/time --help` (Aerie has no `--help` for any command),
`/help time` page. The command list entry for `time` is compared in
spec 28.

## Weather

The clock also drives the weather. What the official server does:

- Each environment asset has, per hour of the day (0 to 23), a weighted
  list of weathers (`WeatherForecasts`: `{"0": [{WeatherId, Weight}, …],
  …}`, the weight 0 when absent) and a seed key (`WeatherForecastSeed`).
  An environment without forecasts takes its parent's whole; an hour
  without one, or a built-in environment, has the `Unknown` weather. The
  seed key, when the file does not name one, is the parent's seed key, so
  the key of the top of the parent chain when nobody names one: an
  environment and its children share their draws unless a child names its
  own key.
- Every tick, when the hour is not the one last drawn for (the first tick
  of a world draws at once), every environment draws its weather for the
  hour. Each draw has a generator of its own: the 48-bit congruential
  generator of `java.util.Random`, seeded with the official three-value
  hash mix of the world seed, the Java `String.hashCode` of the seed key
  and the Java `LocalDateTime.hashCode` of the game date and time at that
  tick (the time of day to the nanosecond). One double from it (26 then 27
  bits over 2^53), capped at 0.99999 and scaled by the sum of the weights,
  has the weights taken off in list order; the first entry that brings it
  to 1e-5 or below is the weather. A list of one entry is taken without a
  draw.
- Once a second (a world-wide counter that starts at 0, so the first tick
  counts) every player is looked at. Its block is the floor of its
  position; when that block differs from the one it was last looked at in
  and its section is loaded, the player's environment is read from the
  section's environments (otherwise the environment found before holds, 0
  at first, and the block is looked at again next time). The weather of
  that environment (none drawn: 0) is sent in `UpdateWeather` (149:
  `weather_index`, `transition_seconds`) when it differs from the last one
  sent to this player (0 before any). The first look at a player in a
  world uses a transition of 0.5 s, every later one 10 s; the first look
  is used up even when nothing is sent.
- A teleport (the join's included) forgets what was sent: the next look
  sends the weather again, with 0.5 s.
- A world can force a weather (`ForcedWeather` in its configuration, set
  by `/weather set`), which every player gets instead, and an entity can
  override one player's weather. While a weather is forced the hourly
  draws stop. When the forced weather changes (set, or reset to none),
  the players are looked at on that same tick, not waiting for the
  second to run out, and the second starts again from there; a reset
  sends each player its environment's weather again.
- `/weather` (permission group `WorldEditor`, each with an optional
  `--world`): `set <weather>` (a weather asset key) forces it and answers
  `server.commands.weather.set.forcedWeatherSet` (`worldName`,
  `weather`); `get` answers `server.commands.weather.get.getForcedWeather`
  with the forced weather's key, or `not locked`; `reset` (alias
  `clear`) removes it and answers
  `server.commands.weather.reset.forcedWeatherReset` (`worldName`). An
  unknown key gets the usual "not found" answer with the closest keys.

In Aerie, `weather.rs` holds the hashes, the generator, the weighted
pick, the section reader and the per-player trackers; `world/weather.rs`
runs them in the world tick right after the clock. The forecasts come
from the start-up cache table `weather_forecasts` (aerie-assets
`registries/weather_forecasts.rs`); the world seed is `--seed`, the one
the terrain uses; a cell's environment is read from the generated
column's environment data (the bytes `SetChunkEnvironments` sends).

The forced weather is held in memory: Aerie has no per-world
configuration, so it is not saved and a restart forgets it. The weather
keys come from the same table (`W index key` lines).

Not done yet: the per-player override, and saving the forced weather. With the stand-in terrain there
are no environment data, so players stay in environment 0 and get no
weather. The draws equal the official ones only for the same world seed
at the same game instant to the nanosecond, which two servers running side
by side do not share; the hashes, the generator and the pick are tested
against values worked out by hand and against the Java runtime.
