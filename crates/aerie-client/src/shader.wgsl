struct Globals {
    view_proj: mat4x4<f32>,
    // Clip space to world, for the sky's view rays.
    inv_view_proj: mat4x4<f32>,
    // Atlas columns and rows.
    atlas: vec4<f32>,
    // The eye, and seconds (for the fluids' drift).
    cam: vec4<f32>,
    // Spec client-07 and client-21, all colours sRGB (the official client
    // lights in gamma space; see `to_gamma` and `out`).
    // Towards the sun (xyz).
    sun_dir: vec4<f32>,
    // Sunlight colour and strength.
    sunlight: vec4<f32>,
    // Sky ambient towards and away from the sun; w: intensity.
    amb_front: vec4<f32>,
    amb_back: vec4<f32>,
    fog_top: vec4<f32>,
    fog_front: vec4<f32>,
    fog_back: vec4<f32>,
    // Distance fog start and end (horizontal), depth fog start and falloff.
    fog: vec4<f32>,
    sky_top: vec4<f32>,
    sky_sunset: vec4<f32>,
    sun_glow: vec4<f32>,
    moon_glow: vec4<f32>,
    // Sun scale, moon scale, stars opacity, moon opacity.
    sky_misc: vec4<f32>,
    cloud_colors: array<vec4<f32>, 4>,
    cloud_offsets: vec4<f32>,
    moon_color: vec4<f32>,
    sun_color: vec4<f32>,
    // Cloud layers in use, stars shown.
    sky_flags: vec4<f32>,
    // World to the sun's shadow map.
    shadow_vp: mat4x4<f32>,
    // On, one texel in uv, strength (1 - the light left in a full shadow),
    // the distance at which shadows are gone (client-24 3.2).
    shadow: vec4<f32>,
    // World to clip for first person (its own projection).
    fp_vp: mat4x4<f32>,
    // Point lights: place, then colour in block light levels.
    lights: array<vec4<f32>, 16>,
    // x: how many.
    light_count: vec4<f32>,
    // The weather's colour filter: the finished picture is multiplied by it.
    color_filter: vec4<f32>,
    // World to clip for the character preview (the inventory's panel).
    preview_vp: mat4x4<f32>,
    // Mood fog: height falloff, global density (0: none), density at the
    // viewer.
    mood_fog: vec4<f32>,
    // World to the far shadow cascade (`shadow_vp` is the near one).
    shadow_vp1: mat4x4<f32>,
};

@group(3) @binding(0) var shadow_map: texture_depth_2d;
@group(3) @binding(1) var shadow_samp: sampler_comparison;
@group(3) @binding(2) var shadow_map1: texture_depth_2d;

// Four taps of a shadow map around `uv` at depth `z`, 0..1 lit.
fn shadow_taps(near: bool, uv: vec2<f32>, z: f32) -> f32 {
    let t = g.shadow.y;
    var s = 0.0;
    if (near) {
        s += textureSampleCompareLevel(shadow_map, shadow_samp, uv + vec2<f32>(-0.5, -0.5) * t, z);
        s += textureSampleCompareLevel(shadow_map, shadow_samp, uv + vec2<f32>(0.5, -0.5) * t, z);
        s += textureSampleCompareLevel(shadow_map, shadow_samp, uv + vec2<f32>(-0.5, 0.5) * t, z);
        s += textureSampleCompareLevel(shadow_map, shadow_samp, uv + vec2<f32>(0.5, 0.5) * t, z);
    } else {
        s += textureSampleCompareLevel(shadow_map1, shadow_samp, uv + vec2<f32>(-0.5, -0.5) * t, z);
        s += textureSampleCompareLevel(shadow_map1, shadow_samp, uv + vec2<f32>(0.5, -0.5) * t, z);
        s += textureSampleCompareLevel(shadow_map1, shadow_samp, uv + vec2<f32>(-0.5, 0.5) * t, z);
        s += textureSampleCompareLevel(shadow_map1, shadow_samp, uv + vec2<f32>(0.5, 0.5) * t, z);
    }
    return s * 0.25;
}

fn shadow_place(vp: mat4x4<f32>, world: vec3<f32>) -> vec3<f32> {
    let c = vp * vec4<f32>(world, 1.0);
    let p = c.xyz / c.w;
    return vec3<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5, p.z);
}

// How much of the sun reaches `world` (1 lit, 0 in shadow), from two
// cascades (client-24 3.2): the near one where it holds the place (a
// little inside its edge, to hide the seam), else the far one, softened
// towards its edge; full light outside both.
fn sun_shadow(world: vec3<f32>) -> f32 {
    if (g.shadow.x < 0.5) {
        return 1.0;
    }
    let a = shadow_place(g.shadow_vp, world);
    if (all(a.xy > vec2<f32>(0.02)) && all(a.xy < vec2<f32>(0.98)) && a.z < 1.0 && a.z > 0.0) {
        return shadow_taps(true, a.xy, a.z);
    }
    let b = shadow_place(g.shadow_vp1, world);
    if (any(b.xy < vec2<f32>(0.0)) || any(b.xy > vec2<f32>(1.0)) || b.z > 1.0 || b.z < 0.0) {
        return 1.0;
    }
    let edge = clamp((0.5 - max(abs(b.x - 0.5), abs(b.y - 0.5))) * 20.0, 0.0, 1.0);
    return mix(1.0, shadow_taps(false, b.xy, b.z), edge);
}

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_samp: sampler;

// The atlas and the target are sRGB: samples come in linear and writes are
// encoded. The official client's light math is on sRGB values, so colours
// go to gamma for it and back out at the end.
fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}

fn out(c: vec3<f32>) -> vec3<f32> {
    // Saturation (inside a fluid, spec client-06) and the colour filter.
    let grey = vec3<f32>(dot(c, vec3<f32>(0.299, 0.587, 0.114)));
    let s = mix(grey, c, g.color_filter.a);
    return pow(max(s * g.color_filter.rgb, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// Fog colour seen along `dir`: away from / towards the sun at the bottom,
// the top colour looking up (client-07).
fn fog_color(top: vec3<f32>, front: vec3<f32>, back: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    let towards_sun = dot(dir, g.sun_dir.xyz) * 0.5 + 0.5;
    let bottom = mix(back, front, towards_sun);
    return mix(bottom, top, clamp(dir.y * 1.25, 0.0, 1.0));
}

// How much fog at `rel` from the eye: the stronger of the distance fog
// (horizontal, a steep curve from start to end) and the depth fog.
fn fog_amount(rel: vec3<f32>) -> f32 {
    var f = 0.0;
    if (g.fog.y > 0.0) {
        let d = length(rel.xz);
        let k = clamp((g.fog.y - d) / max(g.fog.y - g.fog.x, 0.001), 0.0, 1.0);
        f = clamp(exp(-(4.0 * k) * (4.0 * k)) * 1.02, 0.0, 1.0);
        if (g.fog.z > 0.0) {
            let depth = clamp(length(rel) / g.fog.z, 0.0, 1.0);
            f = max(f, pow(depth, g.fog.w));
        }
    }
    return f;
}

// How thick the mood fog is at `rel` (only when the weather has some).
fn mood_thickness(rel: vec3<f32>) -> f32 {
    var amount = length(rel) * g.mood_fog.z;
    if (abs(rel.y) > 0.01) {
        let t = g.mood_fog.x * rel.y;
        amount = amount * (1.0 - exp(-t)) / t;
    }
    // Times the scene's brightness factor: none deep indoors.
    return clamp(1.0 - exp(-g.mood_fog.y * amount), 0.01, 1.0) * g.sky_flags.w;
}

// How much of a surface at `rel` the fogs hide, 0..1.
fn fog_cover(rel: vec3<f32>) -> f32 {
    var f = fog_amount(rel);
    if (g.mood_fog.y > 0.0) {
        f = max(f, mood_thickness(rel));
    }
    return f;
}

fn apply_fog(c: vec3<f32>, rel: vec3<f32>) -> vec3<f32> {
    let dir = normalize(rel);
    var col = fog_color(g.fog_top.rgb, g.fog_front.rgb, g.fog_back.rgb, dir);
    var f = fog_amount(rel);
    // Mood fog (client-07): a height fog (CryTek's falloff fog, as the
    // official renderer has it; its noise variation is left out), in the
    // back colour from below to the front's towards the sun, at least
    // 1 % thick where the weather has some.
    if (g.mood_fog.y > 0.0) {
        let thick = mood_thickness(rel);
        let mood = fog_color(g.fog_back.rgb, g.fog_front.rgb, g.fog_back.rgb, dir);
        col = mix(col, mood, thick);
        f = max(f, thick);
    }
    return mix(c, col, f);
}

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // Tint times face exposure, sRGB.
    @location(1) color: vec3<f32>,
    // Eye to vertex.
    @location(2) rel: vec3<f32>,
    @location(3) alpha: f32,
    // Block light (rgb) and sky light (a), 0..1.
    @location(4) light: vec4<f32>,
};

@vertex
fn vs_main(
    @location(0) pos: vec3<f32>,
    // In atlas tiles.
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) light: vec4<f32>,
) -> VOut {
    return terrain_vertex(pos, uv, color, light);
}

// First person (the own arms and held item): drawn last, their depth
// squeezed into the front 2 % of the range so the world never covers them
// while they still hide each other.
@vertex
fn vs_fp(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) light: vec4<f32>,
) -> VOut {
    var o = terrain_vertex(pos, uv, color, light);
    o.clip = g.fp_vp * vec4<f32>(pos, 1.0);
    o.clip.z = o.clip.z * 0.02;
    return o;
}

// The character preview (the inventory's panel): the own player seen by
// its own camera, in its own rectangle over the interface.
@vertex
fn vs_preview(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) light: vec4<f32>,
) -> VOut {
    var o = terrain_vertex(pos, uv, color, light);
    o.clip = g.preview_vp * vec4<f32>(pos, 1.0);
    return o;
}

// The sun's shadow map: terrain seen from the sun (wind and all).
@vertex
fn vs_shadow(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) light: vec4<f32>,
) -> VOut {
    let p = sway(pos, color.a);
    var o = terrain_vertex(p, uv, color, light);
    if (cascade.x > 0.5) {
        o.clip = g.shadow_vp1 * vec4<f32>(p, 1.0);
    } else {
        o.clip = g.shadow_vp * vec4<f32>(p, 1.0);
    }
    return o;
}

// Which cascade the shadow pass draws (0 near, 1 far).
@group(1) @binding(10) var<uniform> cascade: vec4<f32>;

@fragment
fn fs_shadow(i: VOut) {
    if (textureSample(atlas_tex, atlas_samp, i.uv).a < 0.5) {
        discard;
    }
}

// Foliage sways in the wind (the official "attached wind" motion); the
// strength 0..15 is 255 minus the colour's alpha.
fn sway(pos: vec3<f32>, alpha: f32) -> vec3<f32> {
    let strength = round((1.0 - alpha) * 255.0);
    var p = pos;
    if (strength > 0.0) {
        let dist = strength / 255.0 * 8.0;
        let seed = floor(pos.xz);
        let t = g.cam.w;
        p.x += (cos(seed.x * PI + t * 1.2) + sin(seed.y * PI + t * 1.8) + cos(t * 0.6)) * 0.15 * dist;
        p.z += (cos(seed.x * PI + t * 1.6) + sin(seed.y * PI + t * 1.2) + sin(t * 0.6)) * 0.10 * dist;
    }
    return p;
}

@vertex
fn vs_terrain(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) light: vec4<f32>,
) -> VOut {
    var o = terrain_vertex(sway(pos, color.a), uv, color, light);
    // 0 for what sways (grass, foliage): no ambient occlusion on it.
    o.alpha = select(1.0, 0.0, color.a < 0.999);
    return o;
}

fn terrain_vertex(pos: vec3<f32>, uv: vec2<f32>, color: vec4<f32>, light: vec4<f32>) -> VOut {
    var o: VOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.uv = uv / vec2<f32>(g.atlas.x, g.atlas.y);
    o.color = color.rgb;
    o.rel = pos - g.cam.xyz;
    o.alpha = color.a;
    o.light = light;
    return o;
}

// Fluid faces: `uv` is the tile times FLUID_TILE (mesh/fluid.rs) plus the
// place on the face in blocks; the fragment wraps it inside the tile.
const FLUID_TILE: f32 = 64.0;

@vertex
fn vs_fluid(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) light: vec4<f32>,
) -> VOut {
    var o = terrain_vertex(pos, vec2<f32>(0.0), color, light);
    o.uv = uv;
    return o;
}

// Light on a surface (client-07): the brighter of the sunlight times the
// cell's sky light and twice its block light (the face exposure is in the
// vertex colour), clamped, then the sky ambient where the sky reaches.
// The alpha is the bloom's mask: full-bright faces glow (their light is
// marked by a sky value of 254, never a cell's: those are steps of 17).
fn shade(i: VOut, t: vec4<f32>) -> vec4<f32> {
    // Derivatives only in uniform control flow: the face's normal first.
    let world = i.rel + g.cam.xyz;
    let face = cross(dpdx(world), dpdy(world));
    let n = face_normal(world, i.rel);
    let shadow = sun_shadow(world);
    var c = lit(i, t, shadow, n);
    if (shiny(i.light)) {
        c = gloss(i, c, shadow, face);
    }
    // Full-bright faces glow, unless the fog nearly hides them (client-24 5.2).
    let bright = abs(i.light.a * 255.0 - 254.0) < 0.5 && fog_cover(i.rel) < 0.9;
    return vec4<f32>(dither(out(apply_fog(c, i.rel)), i.clip.xy), mask(select(0.0, 1.0, bright)));
}

// Reflective faces (crystals) carry their red light one off a step of 17
// (`mesh::shiny_red`).
fn shiny(l: vec4<f32>) -> bool {
    let r = u32(round(l.r * 255.0));
    return r % 17u != 0u;
}

// The block light of a vertex, the reflective mark taken off.
fn block_light(l: vec4<f32>) -> vec3<f32> {
    let r = round(l.r * 255.0);
    let rem = r - floor(r / 17.0) * 17.0;
    let fixed_r = select(r, select(r + 1.0, r - 1.0, rem < 8.5), rem > 0.5);
    return vec3<f32>(fixed_r / 255.0, l.g, l.b);
}

// A glossy surface (ours, for the official reflective shading): the sky
// mirrored at grazing angles and the sun's highlight, where the sky
// reaches.
fn gloss(i: VOut, c: vec3<f32>, shadow: f32, face: vec3<f32>) -> vec3<f32> {
    var n = normalize(face);
    if (dot(n, i.rel) > 0.0) {
        n = -n;
    }
    let v = normalize(i.rel);
    let refl = reflect(v, n);
    let sky_seen = fog_color(g.sky_top.rgb, g.fog_front.rgb, g.fog_back.rgb, refl);
    let fres = 0.04 + 0.96 * pow(1.0 - max(dot(-v, n), 0.0), 5.0);
    let open = i.light.a;
    var out_c = mix(c, sky_seen * (0.35 + 0.65 * g.sunlight.a), fres * open * 0.5);
    let spec = pow(max(dot(refl, g.sun_dir.xyz), 0.0), 64.0);
    out_c += g.sunlight.rgb * g.sunlight.a * spec * open * shadow * 0.6;
    return out_c;
}

// The scene's alpha: the bloom's mask when it is on (`sky_flags.z`), else
// opaque, as the frame wants.
fn mask(glow: f32) -> f32 {
    return select(1.0, glow, g.sky_flags.z > 0.5);
}

// The point lights at `world` (client-24 3.4): per channel of strength c
// (0..1), (1 - 0.1 d / c)^1.5 c 0.8, so a channel reaches 10 c blocks; the
// lights combine by the brightest, and the sum is tripled. Added to the
// light, through anything.
fn moving_light(world: vec3<f32>) -> vec3<f32> {
    var l = vec3<f32>(0.0);
    let n = i32(g.light_count.x);
    for (var k = 0; k < n; k = k + 1) {
        let p = g.lights[2 * k];
        let c = max(g.lights[2 * k + 1].rgb / 15.0, vec3<f32>(0.001));
        let d = distance(world, p.xyz);
        let f = pow(max(vec3<f32>(1.0) - 0.1 * d / c, vec3<f32>(0.0)), vec3<f32>(1.5));
        l = max(l, f * c * 0.8);
    }
    return l * 3.0;
}

// How much light a shadow leaves (client-24 3.2), from the map's reach `s`
// (1 lit, 0 shadowed): a full shadow leaves the floor I, the step is short;
// shadows fade where little sky reaches (caves are not doubly dark) and
// with distance, gone at the map's edge.
fn shadow_factor(s: f32, sky: f32, rel: vec3<f32>) -> f32 {
    let floor_i = 1.0 - g.shadow.z;
    var f = clamp(floor_i + s / max(1.0 - floor_i, 0.001), 0.0, 1.0);
    f = clamp(mix(f, 1.0, 0.1 / max(sky, 0.0001)), 0.0, 1.0);
    if (g.shadow.w > 0.0) {
        f = max(f, pow(clamp(length(rel) / g.shadow.w, 0.0, 1.0), 0.75));
    }
    return f;
}

// A tiny animated noise against banding in smooth gradients (fog, sky):
// triangular, in square-root space (client-24 6.4), at `px` on screen.
fn dither(c: vec3<f32>, px: vec2<f32>) -> vec3<f32> {
    let seed = px + vec2<f32>(fract(g.cam.w * 7.13) * 64.0, fract(g.cam.w * 3.71) * 64.0);
    let a = fract(52.9829189 * fract(dot(seed, vec2<f32>(0.06711056, 0.00583715))));
    let b = fract(52.9829189 * fract(dot(seed + vec2<f32>(17.0, 31.0), vec2<f32>(0.06711056, 0.00583715))));
    let r = sqrt(max(c, vec3<f32>(0.0))) + vec3<f32>((a + b - 1.0) / 255.0);
    return r * r;
}

// The lit colour in gamma space, before fog (client-24 3.1); `shadow` is
// the sun's reach and `n` the face's normal. The baked light (the brighter
// of the sunlight times the sky light and twice the block light) plus the
// moving lights, plus the sky ambient by how much the face turns to the
// sun; the shadow then scales all of it.
fn lit(i: VOut, t: vec4<f32>, shadow: f32, n: vec3<f32>) -> vec3<f32> {
    let albedo = to_gamma(t.rgb) * i.color;
    let sky = i.light.a;
    let sun = g.sunlight.rgb * g.sunlight.a * sky;
    let baked = clamp(max(sun, block_light(i.light) * 2.0), vec3<f32>(0.0), vec3<f32>(1.0));
    // The official full light is a normalised RGB10 target the moving lights
    // are blended into: the sum holds at 1 a channel (a torch at noon does
    // not burn the grass).
    let light = min(baked + moving_light(i.rel + g.cam.xyz), vec3<f32>(1.0));
    let k = dot(n, g.sun_dir.xyz) * 0.5 + 0.5;
    let amb = mix(g.amb_back.rgb, g.amb_front.rgb, k) * g.amb_front.w * sky;
    // Under water (client-24 5.3): caustics on what the sky reaches,
    // fading by 1.5 % a block, in place of the clouds' shadows.
    var clouds = 1.0;
    var caustic = 0.0;
    if (g.mood_fog.w > 0.5) {
        let fade = max(1.0 - length(i.rel) * 0.015, 0.0);
        if (fade > 0.0) {
            caustic = caustics(i.rel + g.cam.xyz, g.cam.w) * fade * sky;
        }
    } else {
        clouds = 1.0 - cloud_shadow(i.rel + g.cam.xyz, sky);
    }
    return albedo * (light + amb + caustic) * clouds * shadow_factor(shadow, sky, i.rel);
}

// Cloud shadows on the ground (client-24 5.3): the first cloud layer's
// picture laid flat over the world, drifting with the clouds; its cover
// times the strength times the sky light is taken off the light. The
// size and strength are ours (the official values are set at run time
// and were not found).
const CLOUD_SHADOW_SCALE: f32 = 1.0 / 384.0;
const CLOUD_SHADOW_STRENGTH: f32 = 0.25;

fn cloud_shadow(world: vec3<f32>, sky: f32) -> f32 {
    if (g.sky_flags.x < 0.5) {
        return 0.0;
    }
    let uv = world.xz * CLOUD_SHADOW_SCALE + vec2<f32>(g.cloud_offsets.x);
    let cover = textureSampleLevel(cloud0, sky_samp, uv, 0.0).a;
    return cover * CLOUD_SHADOW_STRENGTH * sky;
}

// The unit normal of the face being drawn, towards the eye, from screen
// derivatives (call in uniform control flow).
fn face_normal(world: vec3<f32>, rel: vec3<f32>) -> vec3<f32> {
    var n = normalize(cross(dpdx(world), dpdy(world)));
    if (dot(n, rel) > 0.0) {
        n = -n;
    }
    return n;
}

// The character preview: an even light (the faces' own shading only), no
// sun shadow, no fog, whatever the world around the player.
@fragment
fn fs_preview(i: VOut) -> @location(0) vec4<f32> {
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    if (t.a < 0.5) {
        discard;
    }
    // No weather filter either.
    return vec4<f32>(pow(to_gamma(t.rgb) * i.color, vec3<f32>(2.2)), 1.0);
}

// Solid cubes: no alpha test, so the GPU can drop hidden pixels early.
@fragment
fn fs_opaque(i: VOut) -> @location(0) vec4<f32> {
    return shade(i, textureSample(atlas_tex, atlas_samp, i.uv));
}

// The solid world before the occlusion also writes what the occlusion
// needs (spec client-24 2 and 3.1 step 4): whether the pixel receives it
// (not swaying plants, not full-bright) and its exponent, (2.5 − sky
// light) × (1 − min(0.5, luma of the albedo)), over 2.5.
struct WorldOut {
    @location(0) color: vec4<f32>,
    @location(1) ao: vec4<f32>,
};

fn ao_info(i: VOut, t: vec4<f32>) -> vec4<f32> {
    let bright = abs(i.light.a * 255.0 - 254.0) < 0.5;
    let receives = i.alpha > 0.5 && !bright;
    let b = min(0.5, dot(to_gamma(t.rgb) * i.color, vec3<f32>(0.299, 0.587, 0.114)));
    let e = (2.5 - clamp(i.light.a, 0.0, 1.0)) * (1.0 - b);
    return vec4<f32>(select(0.0, 1.0, receives), e / 2.5, 0.0, 1.0);
}

@fragment
fn fs_opaque_ao(i: VOut) -> WorldOut {
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    return WorldOut(shade(i, t), ao_info(i, t));
}

@fragment
fn fs_cutout_ao(i: VOut) -> WorldOut {
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    if (t.a < 0.5) {
        discard;
    }
    return WorldOut(shade(i, t), ao_info(i, t));
}

// Leaves, plants, glass: transparent texels are not drawn.
@fragment
fn fs_cutout(i: VOut) -> @location(0) vec4<f32> {
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    if (t.a < 0.5) {
        discard;
    }
    return shade(i, t);
}

// Decals over blocks. The outline of the block aimed at (a flat line) is
// its own colour, alpha-blended. A crack (spec client-02) is laid over the
// surface with the "overlay" mode: for a surface below half, 2 x surface x
// crack at the crack's alpha. Its pipeline blends src x dst + dst x (1 - a),
// so the fragment gives 2 x crack x a: dst x (1 - a + 2 x crack x a), the
// same on the lit colour as on the surface since light multiplies. Fog
// fades the crack out with the terrain.
@fragment
fn fs_decal(i: VOut) -> @location(0) vec4<f32> {
    if (i.uv.x < 0.0) {
        return vec4<f32>(out(i.color), i.alpha);
    }
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    let a = t.a * (1.0 - fog_amount(i.rel));
    return vec4<f32>(min(2.0 * t.rgb * a, vec3<f32>(1.0)), a);
}

// Fluids: the texture repeats once a block and drifts slowly; blended
// with its own alpha times the vertex's.
@fragment
fn fs_fluid(i: VOut) -> @location(0) vec4<f32> {
    let tile = floor(i.uv / FLUID_TILE);
    let local = i.uv - tile * FLUID_TILE + vec2<f32>(0.11, 0.07) * g.cam.w;
    // Half a texel inside the tile, as the other faces keep.
    let inset = 0.5 / 32.0;
    let f = clamp(fract(local), vec2<f32>(inset), vec2<f32>(1.0 - inset));
    let size = vec2<f32>(g.atlas.x, g.atlas.y);
    // The gradient of the unwrapped place: no seam where it wraps.
    let t = textureSampleGrad(atlas_tex, atlas_samp, (tile + f) / size, dpdx(local) / size, dpdy(local) / size);
    let world = i.rel + g.cam.xyz;
    let shadow = sun_shadow(world);
    let face_n = face_normal(world, i.rel);
    var c = lit(i, t, shadow, face_n);
    var a = t.a * i.alpha;
    let is_water = max(i.light.r, max(i.light.g, i.light.b)) < 0.5;
    // The full water shading (client-06, client-24 4.3) where the scene
    // behind is at hand (`water.rs`); blended over it in the shader.
    if (is_water && g.light_count.y > 0.5) {
        return vec4<f32>(out(apply_fog(water(i, c, world, face_n), i.rel)), 1.0);
    }
    // Else: water (not glowing fluids like lava) mirrors the sky: more at
    // grazing angles (Fresnel), with small moving ripples on its top and
    // the sun's glint. Our own stand-in for the official water shading.
    if (is_water) {
        var n = normalize(cross(dpdx(world), dpdy(world)));
        if (dot(n, i.rel) > 0.0) {
            n = -n;
        }
        if (n.y > 0.8) {
            let q = world.xz;
            let tm = g.cam.w;
            let r = vec2<f32>(
                sin(q.x * 1.7 + tm * 1.3) + 0.7 * sin(q.y * 2.3 - tm * 1.1),
                cos(q.y * 1.9 + tm * 1.2) + 0.6 * cos(q.x * 2.1 + tm * 0.9),
            ) * 0.035;
            n = normalize(vec3<f32>(r.x, 1.0, r.y));
        }
        let v = normalize(i.rel);
        let refl = reflect(v, n);
        let sky_seen = fog_color(g.sky_top.rgb, g.fog_front.rgb, g.fog_back.rgb, refl);
        let fres = 0.02 + 0.98 * pow(1.0 - max(dot(-v, n), 0.0), 5.0);
        let open = i.light.a;
        c = mix(c, sky_seen * (0.35 + 0.65 * g.sunlight.a), fres * open * 0.8);
        let glint = pow(max(dot(refl, g.sun_dir.xyz), 0.0), 180.0);
        c += g.sunlight.rgb * g.sunlight.a * glint * open * shadow * 0.8;
        a = mix(a, 1.0, fres * 0.6);
    }
    return vec4<f32>(out(apply_fog(c, i.rel)), a);
}

// After the fluids, where bloom is on: marks the glowing ones (full bright,
// as `shade` tells) in the scene's alpha, the bloom's mask; nothing else
// is written.
@fragment
fn fs_fluid_glow(i: VOut) -> @location(0) vec4<f32> {
    if (abs(i.light.a * 255.0 - 254.0) >= 0.5) {
        discard;
    }
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

// The sky (client-07, client-21): drawn first over the whole frame, from
// the view ray of each pixel.
struct SOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn sky_vs(@builtin(vertex_index) i: u32) -> SOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var o: SOut;
    o.clip = vec4<f32>(p, 1.0, 1.0);
    o.ndc = p;
    return o;
}

// The sky's pictures (`sky.rs`).
@group(2) @binding(0) var sky_samp: sampler;
@group(2) @binding(1) var sun_tex: texture_2d<f32>;
@group(2) @binding(2) var moon_tex: texture_2d<f32>;
@group(2) @binding(3) var stars_tex: texture_2d<f32>;
@group(2) @binding(4) var cloud0: texture_2d<f32>;
@group(2) @binding(5) var cloud1: texture_2d<f32>;
@group(2) @binding(6) var cloud2: texture_2d<f32>;
@group(2) @binding(7) var cloud3: texture_2d<f32>;

const PI: f32 = 3.14159265;

// Where a direction meets a sphere, as texture coordinates.
fn sphere_uv(p: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(atan2(p.z, p.x) / (2.0 * PI) + 0.5, acos(clamp(p.y, -1.0, 1.0)) / PI);
}

// A body's picture (sun, moon) seen along `dir`: a square facing the eye
// around `at`, `half` wide each way (in units of distance).
fn body_uv(dir: vec3<f32>, at: vec3<f32>, half: f32) -> vec3<f32> {
    let side = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(at.y) > 0.99);
    let right = normalize(cross(side, at));
    let up = cross(at, right);
    let d = dot(dir, at);
    let p = vec2<f32>(dot(dir, right), dot(dir, up)) / max(d, 1e-4);
    let uv = p / (2.0 * half) + 0.5;
    let inside = d > 0.0 && all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    return vec3<f32>(uv, select(0.0, 1.0, inside));
}

fn over(c: vec4<f32>, base: vec4<f32>) -> vec4<f32> {
    let a = base.a + c.a * (1.0 - base.a);
    let rgb = (base.rgb * base.a + c.rgb * c.a * (1.0 - base.a)) / max(a, 1e-4);
    return vec4<f32>(rgb, a);
}

fn layer(t: vec4<f32>, k: i32) -> vec4<f32> {
    let col = g.cloud_colors[k];
    return vec4<f32>(to_gamma(t.rgb) * col.rgb, t.a * col.a);
}

@fragment
fn sky_fs(i: SOut) -> @location(0) vec4<f32> {
    let far = g.inv_view_proj * vec4<f32>(i.ndc, 1.0, 1.0);
    let near = g.inv_view_proj * vec4<f32>(i.ndc, 0.0, 1.0);
    let dir = normalize(far.xyz / far.w - near.xyz / near.w);
    let sun = g.sun_dir.xyz;
    // The gradient: the fog colours at the bottom, the sky's top colour up.
    var c = fog_color(g.sky_top.rgb, g.fog_front.rgb, g.fog_back.rgb, dir);
    // The sunset: a wide flat band around the sun.
    var off = dir - sun;
    off.y = off.y * 6.0;
    off.x = off.x * 2.0;
    let sunset = 1.0 - length(off) * 0.5;
    c = mix(c, g.sky_sunset.rgb, clamp(sunset * g.sky_sunset.a, 0.0, 1.0));
    let night = clamp(-sun.y * 1.5, 0.0, 1.0);
    let half_pi = 1.5707964;
    // Stars at night, more of them higher up.
    let suv = sphere_uv(dir);
    let st = textureSample(stars_tex, sky_samp, vec2<f32>(suv.x * 2.0 - sun.x * 0.1, suv.y * 2.0));
    if (g.sky_flags.y > 0.5) {
        let high = clamp(dir.y * 5.0, 0.0, 1.0);
        let vis = min(night * high * g.sky_misc.z * st.a * abs(dir.y * 1.5), 1.0);
        c = mix(c, to_gamma(st.rgb), vis);
    }
    // Glows around the sun and, opposite, the moon.
    let ds = min(distance(dir, sun) / (g.sky_misc.x * 0.4), 0.99);
    let gs = 1.0 - clamp(sin(ds * half_pi), 0.0, 1.0);
    c = mix(c, g.sun_glow.rgb, clamp(g.sun_glow.a * gs * (1.0 - night * 2.0), 0.0, 1.0));
    let dm = min(distance(dir, -sun) / (g.sky_misc.y * 0.4), 0.99);
    let gm = 1.0 - clamp(sin(dm * half_pi), 0.0, 1.0);
    c = mix(c, g.moon_glow.rgb, clamp(g.moon_glow.a * gm * g.sky_misc.w, 0.0, 1.0));
    // The sun and the moon (opposite it): pictures 0.102 x scale across
    // each way at unit distance.
    let su = body_uv(dir, sun, 0.102 * g.sky_misc.x);
    let sp = textureSample(sun_tex, sky_samp, su.xy);
    c = mix(c, to_gamma(sp.rgb) * g.sun_color.rgb, sp.a * su.z * (1.0 - night));
    let mu = body_uv(dir, -sun, 0.102 * g.sky_misc.y);
    let mp = textureSample(moon_tex, sky_samp, mu.xy);
    c = mix(c, to_gamma(mp.rgb) * g.moon_color.rgb, mp.a * mu.z * g.sky_misc.w);
    // The sun and the moon glow (the bloom's mask, as the official bloom
    // takes them), less where clouds pass over.
    var glow = max(sp.a * su.z * (1.0 - night), mp.a * mu.z * g.sky_misc.w);
    // Clouds: up to four layers on a sphere lowered by half its radius, so
    // they start at the horizon and thin out towards it.
    let t = (-dir.y + sqrt(dir.y * dir.y + 3.0)) * 0.5;
    let p = t * dir + vec3<f32>(0.0, 0.5, 0.0);
    let fade = clamp((p.y - 0.5) * 2.0, 0.0, 1.0);
    let cuv = sphere_uv(p) * vec2<f32>(8.0, 4.0);
    let o = g.cloud_offsets;
    let t0 = textureSample(cloud0, sky_samp, cuv + vec2<f32>(o.x));
    let t1 = textureSample(cloud1, sky_samp, cuv + vec2<f32>(o.y));
    let t2 = textureSample(cloud2, sky_samp, cuv + vec2<f32>(o.z));
    let t3 = textureSample(cloud3, sky_samp, cuv + vec2<f32>(o.w));
    let n = i32(g.sky_flags.x);
    var cl = vec4<f32>(0.0);
    if (n > 0) { cl = layer(t0, 0); }
    if (n > 1) { cl = over(layer(t1, 1), cl); }
    if (n > 2) { cl = over(layer(t2, 2), cl); }
    if (n > 3) { cl = over(layer(t3, 3), cl); }
    c = mix(c, cl.rgb, cl.a * fade);
    glow = glow * (1.0 - cl.a * fade);
    return vec4<f32>(out(c), mask(glow));
}

// The touch controls and the menus: coloured shapes in clip space, each
// vertex pointing into the UI atlas (a solid block for flat shapes, glyph
// and corner coverage for the rest); the colour is multiplied by coverage.
@group(1) @binding(0) var ui_tex: texture_2d<f32>;
@group(1) @binding(1) var ui_samp: sampler;
// The touch controls' pictures (RGBA): a vertex samples them when its u is
// 2 or more (touch/art.rs, SHEET_U), tinted by its colour.
@group(1) @binding(2) var icon_tex: texture_2d<f32>;
// The interface documents' pictures (uidoc): u of 4 or more.
@group(1) @binding(3) var doc_tex: texture_2d<f32>;

struct UOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn ui_vs(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
) -> UOut {
    var o: UOut;
    o.clip = vec4<f32>(pos, 0.0, 1.0);
    o.uv = uv;
    o.color = color;
    return o;
}

@fragment
fn ui_fs(i: UOut) -> @location(0) vec4<f32> {
    let cov = textureSample(ui_tex, ui_samp, i.uv).r;
    let pic = textureSample(icon_tex, ui_samp, i.uv - vec2<f32>(2.0, 0.0));
    let doc = textureSample(doc_tex, ui_samp, i.uv - vec2<f32>(4.0, 0.0));
    if (i.uv.x >= 4.0) {
        return doc * i.color;
    }
    if (i.uv.x >= 2.0) {
        return pic * i.color;
    }
    return vec4<f32>(i.color.rgb, i.color.a * cov);
}

// ---- Ambient occlusion (spec client-24 3.3, without a G-buffer yet) ----
//
// After the solid world (terrain, cutouts, entities) is drawn: at half
// resolution, `fs_ssao` works out the occlusion from the depth alone (the
// normal from the depth's neighbours), `fs_ssao_blur` smooths it keeping
// edges, and `fs_ssao_apply` multiplies the frame by it, fading under fog.
// The AO targets are RGBA8: occlusion in red, the distance from the eye
// packed in green and blue (as the official client does, no float target
// needed).

@group(1) @binding(8) var ao_depth: texture_depth_2d;
@group(1) @binding(9) var ao_tex: texture_2d<f32>;
// Full resolution: receives occlusion (r), its exponent over 2.5 (g).
@group(1) @binding(10) var ao_mask: texture_2d<f32>;

// The world position of the depth texel `px`, and its depth (1: sky).
fn ao_world(px: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(ao_depth));
    let q = clamp(px, vec2<i32>(0), size - vec2<i32>(1));
    let d = textureLoad(ao_depth, q, 0);
    let uv = (vec2<f32>(q) + 0.5) / vec2<f32>(size);
    let w = g.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    return vec4<f32>(w.xyz / w.w, d);
}

// The occlusion reaches this far from the eye, in blocks.
const AO_FAR: f32 = 90.0;
// Its radius, in blocks.
const AO_RADIUS: f32 = 0.95;
const AO_TAPS: i32 = 10;

fn ao_pack(ao: f32, dist: f32) -> vec4<f32> {
    let d = clamp(dist / 256.0, 0.0, 1.0) * 255.0;
    return vec4<f32>(ao, floor(d) / 255.0, fract(d), 1.0);
}

fn ao_dist(t: vec4<f32>) -> f32 {
    return (t.g * 255.0 + t.b) / 255.0 * 256.0;
}

// A 4x4 ordered pattern (0..1): the blur's 4x4 box takes it out exactly.
fn bayer4(p: vec2<i32>) -> f32 {
    let x = u32(p.x) & 3u;
    let y = u32(p.y) & 3u;
    var m = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
    return (m[y * 4u + x] + 0.5) / 16.0;
}

@fragment
fn fs_ssao(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let half = vec2<i32>(pos.xy);
    let full = half * 2;
    let c = ao_world(full);
    if (c.w >= 1.0) {
        return ao_pack(1.0, 255.0);
    }
    let rel = c.xyz - g.cam.xyz;
    let dist = length(rel);
    if (dist > AO_FAR) {
        return ao_pack(1.0, dist);
    }
    // The normal: of the two neighbours each way, the one on the same
    // surface (the smaller step).
    let r = ao_world(full + vec2<i32>(2, 0)).xyz - c.xyz;
    let l = c.xyz - ao_world(full - vec2<i32>(2, 0)).xyz;
    let u = ao_world(full + vec2<i32>(0, 2)).xyz - c.xyz;
    let dn = c.xyz - ao_world(full - vec2<i32>(0, 2)).xyz;
    let dx = select(l, r, dot(r, r) < dot(l, l));
    let dy = select(dn, u, dot(u, u) < dot(dn, dn));
    var n = normalize(cross(dx, dy));
    if (dot(n, rel) > 0.0) {
        n = -n;
    }
    let size = vec2<f32>(textureDimensions(ao_depth));
    // The radius on screen (full resolution pixels): 500 x the radius at
    // one block away on a 1920 wide picture.
    let screen_r = clamp(500.0 * AO_RADIUS * (size.x / 1920.0) / max(dist, 0.1), 2.0, size.x * 0.2);
    let bias = mix(0.075, 0.25, dist / AO_FAR);
    let spin = bayer4(half) * 6.2831853;
    var sum = 0.0;
    for (var k = 0; k < AO_TAPS; k = k + 1) {
        let a = f32(k) * 2.3999632 + spin;
        let rr = sqrt((f32(k) + 0.5) / f32(AO_TAPS)) * screen_r;
        let off = vec2<f32>(cos(a) * 0.75, sin(a)) * rr;
        let t = ao_world(full + vec2<i32>(round(off)));
        if (t.w >= 1.0) {
            continue;
        }
        let v = t.xyz - c.xyz;
        sum += 4.0 * max(1.0 - dot(v, v) / (AO_RADIUS * AO_RADIUS), 0.0) * max(dot(v, n) - bias, 0.0);
    }
    let occl = clamp(2.0 * sum / f32(AO_TAPS), 0.0, 0.2);
    // Faded in over the first blocks and out towards the far end.
    let w = clamp(0.3 * dist, 0.0, 1.0) * clamp(1.0 - dist / AO_FAR, 0.0, 1.0);
    return ao_pack(1.0 - occl * w, dist);
}

@fragment
fn fs_ssao_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let size = vec2<i32>(textureDimensions(ao_tex));
    let c = textureLoad(ao_tex, p, 0);
    let d0 = ao_dist(c);
    var sum = 0.0;
    var wsum = 0.0;
    for (var y = -2; y <= 1; y = y + 1) {
        for (var x = -2; x <= 1; x = x + 1) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), size - vec2<i32>(1));
            let t = textureLoad(ao_tex, q, 0);
            let w = max(1.0 - abs(ao_dist(t) - d0) / (0.05 * d0 + 0.3), 0.0);
            sum += t.r * w;
            wsum += w;
        }
    }
    return vec4<f32>(select(c.r, sum / wsum, wsum > 0.0), c.g, c.b, 1.0);
}

// Multiplies the frame (blend: destination x source): the occlusion,
// stronger than it is (the official raises it to a power by the light and
// the surface's brightness; without those, a fixed one), back to linear
// for the target, and less where the fog covers the surface.
@fragment
fn fs_ssao_apply(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let full = vec2<i32>(pos.xy);
    let c = ao_world(full);
    let m = textureLoad(ao_mask, full, 0);
    if (c.w >= 1.0 || m.r < 0.5) {
        return vec4<f32>(1.0);
    }
    let rel = c.xyz - g.cam.xyz;
    let dist = length(rel);
    if (dist > AO_FAR) {
        return vec4<f32>(1.0);
    }
    // The four nearest half resolution texels, by how close their distance is.
    let size = vec2<i32>(textureDimensions(ao_tex));
    let base = (full - vec2<i32>(1)) / 2;
    var sum = 0.0;
    var wsum = 0.0;
    for (var y = 0; y <= 1; y = y + 1) {
        for (var x = 0; x <= 1; x = x + 1) {
            let q = clamp(base + vec2<i32>(x, y), vec2<i32>(0), size - vec2<i32>(1));
            let t = textureLoad(ao_tex, q, 0);
            let w = 1.0 / (0.0001 + abs(ao_dist(t) - dist));
            sum += t.r * w;
            wsum += w;
        }
    }
    let a = pow(sum / wsum, m.g * 2.5);
    let k = mix(pow(a, 2.2), 1.0, fog_cover(rel));
    return vec4<f32>(k, k, k, 1.0);
}

// ---- Water (spec client-06, client-24 4.3) ----
//
// The solid world behind the surface at half resolution, and its distance
// from the eye (packed as the occlusion keeps it).
@group(1) @binding(11) var water_scene: texture_2d<f32>;
@group(1) @binding(12) var water_samp: sampler;
@group(1) @binding(13) var water_dist: texture_2d<f32>;

fn behind_dist(px: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(water_dist));
    let q = clamp(vec2<i32>(px * 0.5), vec2<i32>(0), size - vec2<i32>(1));
    return ao_dist(textureLoad(water_dist, q, 0));
}

/// One layer of the caustics pattern: bright along the edges between
/// moving cells (ours; the official reads a texture).
fn caustic_cells(p: vec2<f32>, t: f32) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    var f1 = 8.0;
    var f2 = 8.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let o = vec2<f32>(f32(x), f32(y));
            let c = cell + o;
            let h = fract(sin(vec2<f32>(dot(c, vec2<f32>(127.1, 311.7)), dot(c, vec2<f32>(269.5, 183.3)))) * 43758.547);
            let d2 = o + 0.5 + 0.4 * sin(vec2<f32>(t) + 6.2831 * h) - f;
            let d = dot(d2, d2);
            if (d < f1) {
                f2 = f1;
                f1 = d;
            } else if (d < f2) {
                f2 = d;
            }
        }
    }
    return 1.0 - smoothstep(0.0, 0.22, sqrt(f2) - sqrt(f1));
}

/// The caustics' strength at a point under water (spec client-24 5.3):
/// two layers drifting apart (also by height), the smaller of the two
/// × 1.5, times the intensity.
fn caustics(at: vec3<f32>, tm: f32) -> f32 {
    let base = at.xz * CAUSTICS_SCALE;
    let off = vec2<f32>(at.y * 0.02, -at.y * 0.01) - vec2<f32>(tm * 0.03);
    let a = caustic_cells(base + off, tm * 0.7);
    let b = caustic_cells(base - off + vec2<f32>(0.37, 0.61), tm * 0.9);
    return min(a, b) * 1.5 * CAUSTICS_INTENSITY;
}

/// Caustics cells per block, and how much they add.
const CAUSTICS_SCALE: f32 = 0.6;
const CAUSTICS_INTENSITY: f32 = 0.5;

/// Marches a ray from `start` along `dir` through the solid world's
/// distances; returns the screen place (0..1) where it first passes just
/// behind something drawn, z 1 on a hit.
fn ssr(start: vec3<f32>, dir: vec3<f32>, size: vec2<f32>) -> vec3<f32> {
    var t = 0.4;
    for (var k = 0; k < 24; k++) {
        let p = start + dir * t;
        let clip = g.view_proj * vec4<f32>(p, 1.0);
        if (clip.w <= 0.0) {
            break;
        }
        let uv = clip.xy / clip.w * vec2<f32>(0.5, -0.5) + 0.5;
        if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
            break;
        }
        let ray = length(p - g.cam.xyz);
        let scene = behind_dist(uv * size);
        if (scene < ray && ray - scene < max(1.0, t * 0.25)) {
            return vec3<f32>(uv, 1.0);
        }
        t *= 1.25;
    }
    return vec3<f32>(0.0);
}

fn schlick(cos_a: f32) -> f32 {
    // Refractive index 1.5: R0 = 0.04.
    return 0.04 + 0.96 * pow(1.0 - clamp(cos_a, 0.0, 1.0), 5.0);
}

// The water's colour (gamma space, before fog): the refracted scene behind
// tinted by the water by how deep it is, under the surface's sky
// reflection and the sun's glint by the Fresnel terms, and a bright line
// where it meets the shore. `c` is the lit water texture.
fn water(i: VOut, c: vec3<f32>, world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let size = g.light_count.zw;
    let px = i.clip.xy;
    let uv = px / size;
    let dist = length(i.rel);
    let to_eye = -i.rel / max(dist, 0.0001);
    let horizontal = select(0.0, 1.0, abs(n.y) > 0.8);
    // Small waves (ours: a few moving sines for the official wave
    // textures) and the bent normal they make with the face's.
    let q = world.xz;
    let tm = g.cam.w;
    let r = vec2<f32>(
        sin(q.x * 1.7 + tm * 1.3) + 0.7 * sin(q.y * 2.3 - tm * 1.1),
        cos(q.y * 1.9 + tm * 1.2) + 0.6 * cos(q.x * 2.1 + tm * 0.9),
    ) * 0.12;
    let small = normalize(vec3<f32>(r.x, 1.0, r.y));
    let bent = normalize(small * 3.0 + vec3<f32>(0.0, 10.5 * horizontal, 0.0)) * sign(n.y + 0.0001);
    let fresnel_real = schlick(dot(to_eye, n));
    let fresnel_bent = schlick(dot(to_eye, bent));
    let above = to_eye.y > 0.0;

    // Refraction: the scene behind, offset by the waves (a steady size in
    // the world, less near what is under the surface), or straight through
    // where the offset lands on something in front of the water.
    var depth = behind_dist(px) - dist;
    let strength = clamp(75.0 / max(dist, 0.001) * 3.0, 0.0, 75.0) * clamp(abs(depth), 0.0, 1.0);
    var ruv = uv + small.xz / size * strength * 0.5;
    let rdepth = behind_dist(ruv * size) - dist;
    if (rdepth > 0.0) {
        depth = rdepth;
    } else {
        ruv = uv;
    }
    var refracted = to_gamma(textureSampleLevel(water_scene, water_samp, ruv, 0.0).rgb);
    // Caustics on the bottom seen from above, within 64 blocks, where the
    // sun reaches the water.
    if (above && dist < 64.0) {
        let bottom = world + (i.rel / max(dist, 0.0001)) * max(depth, 0.0);
        let k = caustics(bottom, tm) * (1.0 - dist / 64.0) * i.light.a;
        refracted += refracted * k * 1.35;
    }
    // Deeper water: darker, less red, more of the water's own colour.
    let deep = clamp(depth * 0.075, 0.0, 1.0);
    var under = c * mix(1.0, 0.75, deep);
    under.r *= mix(0.1, 1.0, deep);
    var coef = mix(0.7, 0.99, deep);
    if (!above) {
        coef -= 0.05;
    }
    let under_col = mix(refracted, under, coef);

    // The surface: the sky (towards the sun's colour near it) by the
    // Fresnel term where the sky reaches, and the sun's glint.
    var surface = c;
    let sky = i.light.a;
    if (above && horizontal > 0.5) {
        let near_sun = pow(dot(-to_eye, g.sun_dir.xyz) * 0.5 + 0.5, 300.0);
        let sky_col = mix(fog_color(g.fog_top.rgb, g.fog_front.rgb, g.fog_back.rgb, reflect(-to_eye, bent)), g.sun_color.rgb, near_sun);
        surface = mix(c, sky_col, clamp(fresnel_real * sky, 0.0, 1.0));
        var glint = pow(max(dot(reflect(-g.sun_dir.xyz, small), to_eye), 0.0), 2000.0) * 25.0 * sky;
        // Screen-space reflection at grazing angles (the official medium
        // quality's threshold): the scene's copy where the reflected ray
        // passes behind something drawn, at most 80 %, fading towards the
        // screen's edges; no sun glint where something is reflected.
        if (min(fresnel_real, fresnel_bent) > 0.5) {
            let hit = ssr(world, reflect(-to_eye, bent), size);
            if (hit.z > 0.5) {
                let e = abs(vec2<f32>(0.5) - hit.xy);
                let edge = clamp(e.x + e.y, 0.0, 1.0);
                let k = smoothstep(0.5, 1.0, fresnel_real * 1.25) * 0.8 * (1.0 - edge * edge);
                let seen = to_gamma(textureSampleLevel(water_scene, water_samp, hit.xy, 0.0).rgb);
                surface = mix(surface, seen, k);
                glint = 0.0;
            }
        }
        surface += g.sun_color.rgb * g.sunlight.a * glint;
    }
    let blend = clamp(fresnel_bent * fresnel_real * horizontal, 0.0, 1.0);
    var col = mix(under_col, surface, blend);
    // The shoreline: a bright edge where the water is thinner than half a
    // block against what is behind it.
    if (depth > -0.025 && depth < 0.5 && dist < 128.0) {
        let shore = mix(under_col, vec3<f32>(1.0), dot(under_col, vec3<f32>(0.299, 0.587, 0.114)));
        col = mix(col, shore, 1.0 - clamp(depth * 5.0, 0.0, 1.0));
    }
    return col;
}

