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

struct P {
    // x, y: one texel of `src`; z: intensity; w: power.
    k: vec4<f32>,
};
@group(1) @binding(0) var<uniform> p: P;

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

// The scene plus its glow, added in gamma space as the official post
// effect does, onto the frame.
@fragment
fn composite_fs(i: B) -> @location(0) vec4<f32> {
    let c = to_gamma(textureSample(src, samp, i.uv).rgb);
    let b = textureSample(bloom, samp, i.uv).rgb * p.k.z;
    let g = clamp(c + b, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(g, vec3<f32>(2.2)), 1.0);
}
