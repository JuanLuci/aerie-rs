// Bloom (spec client-21's look; our own chain, cheap enough for phones).
// The world is drawn into `scene`, whose alpha says how much each pixel
// glows: full-bright blocks 1, the sun and the moon their picture's cover,
// the rest 0. `select` keeps the glowing light at half resolution (as the
// official select does, the colour to the power 8 in gamma space), `down`
// halves it again and again with a small blur, `up` adds each level back
// into the one above it, and `composite` lays the result over the scene
// (times the bloom intensity) onto the frame, stretching a scene drawn at
// a lower resolution.
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var bloom: texture_2d<f32>;
@group(0) @binding(3) var shaft: texture_2d<f32>;

struct P {
    // x, y: one texel of `src`; z: intensity; w: power.
    k: vec4<f32>,
};
@group(1) @binding(0) var<uniform> p: P;

struct S {
    // x, y: the sun on screen (0..1, y down); z: the shafts' strength
    // times their intensity (0: none); w: width over height.
    sun: vec4<f32>,
};
@group(2) @binding(0) var<uniform> s: S;

struct B {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> B {
    // One triangle that covers the target.
    let v = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: B;
    o.clip = vec4<f32>(v * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(v.x, 1.0 - v.y);
    return o;
}

fn to_gamma(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}

fn glow(uv: vec2<f32>) -> vec3<f32> {
    let c = textureSample(src, samp, uv);
    return pow(to_gamma(c.rgb), vec3<f32>(p.k.w)) * c.a;
}

// Four taps over the 2x2 scene texels under each half-size texel.
@fragment
fn select_fs(i: B) -> @location(0) vec4<f32> {
    let d = p.k.xy * 0.5;
    let s = glow(i.uv + vec2<f32>(-d.x, -d.y)) + glow(i.uv + vec2<f32>(d.x, -d.y))
        + glow(i.uv + vec2<f32>(-d.x, d.y)) + glow(i.uv + vec2<f32>(d.x, d.y));
    return vec4<f32>(s * 0.25, 1.0);
}

// Halving with a blur (the dual filter: the middle and four corners).
@fragment
fn down_fs(i: B) -> @location(0) vec4<f32> {
    let d = p.k.xy;
    var s = textureSample(src, samp, i.uv).rgb * 4.0;
    s += textureSample(src, samp, i.uv + vec2<f32>(-d.x, -d.y)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(d.x, -d.y)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(-d.x, d.y)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(d.x, d.y)).rgb;
    return vec4<f32>(s / 8.0, 1.0);
}

// Doubling with a tent blur; added onto the level above.
@fragment
fn up_fs(i: B) -> @location(0) vec4<f32> {
    let d = p.k.xy;
    var s = textureSample(src, samp, i.uv + vec2<f32>(-2.0 * d.x, 0.0)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(2.0 * d.x, 0.0)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(0.0, -2.0 * d.y)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(0.0, 2.0 * d.y)).rgb;
    s += textureSample(src, samp, i.uv + vec2<f32>(-d.x, -d.y)).rgb * 2.0;
    s += textureSample(src, samp, i.uv + vec2<f32>(d.x, -d.y)).rgb * 2.0;
    s += textureSample(src, samp, i.uv + vec2<f32>(-d.x, d.y)).rgb * 2.0;
    s += textureSample(src, samp, i.uv + vec2<f32>(d.x, d.y)).rgb * 2.0;
    return vec4<f32>(s / 12.0, 1.0);
}

// The sunshafts' source: the scene's light weighted by its own
// brightness (so the bright sky counts and the dark ground hardly does),
// fading out away from the sun on screen.
@fragment
fn shaft_mask_fs(i: B) -> @location(0) vec4<f32> {
    let c = to_gamma(textureSample(src, samp, i.uv).rgb);
    let lum = dot(c, vec3<f32>(1.0 / 3.0));
    var d = i.uv - s.sun.xy;
    d.x = d.x * s.sun.w;
    let f = clamp(1.0 - length(d) / 0.7, 0.0, 1.0);
    return vec4<f32>(c * lum * f * f, 1.0);
}

// The shafts: the mask smeared towards the sun, each step nearer to it
// weighing less, so what blocks the light leaves a shadow streak.
const SHAFT_STEPS: i32 = 16;
@fragment
fn shaft_blur_fs(i: B) -> @location(0) vec4<f32> {
    var col = vec3<f32>(0.0);
    var w = 1.0;
    let step = (s.sun.xy - i.uv) * (0.6 / f32(SHAFT_STEPS));
    var uv = i.uv;
    for (var k = 0; k < SHAFT_STEPS; k = k + 1) {
        col += textureSample(src, samp, uv).rgb * w;
        w = w * 0.94;
        uv = uv + step;
    }
    return vec4<f32>(col * (1.0 / 8.0), 1.0);
}

// The scene plus its glow and its sunshafts (where brighter than the
// glow), added in gamma space as the official post effect does, onto the
// frame.
@fragment
fn composite_fs(i: B) -> @location(0) vec4<f32> {
    let c = to_gamma(textureSample(src, samp, i.uv).rgb);
    let b = textureSample(bloom, samp, i.uv).rgb * p.k.z;
    let sh = textureSample(shaft, samp, i.uv).rgb * s.sun.z;
    let g = clamp(c + b + max(sh - b, vec3<f32>(0.0)), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(g, vec3<f32>(2.2)), 1.0);
}
