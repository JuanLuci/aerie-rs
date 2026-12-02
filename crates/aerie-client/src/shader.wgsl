struct Globals {
    view_proj: mat4x4<f32>,
    // Atlas columns and rows, fog start and end (blocks).
    atlas: vec4<f32>,
    // The eye, and seconds (for the fluids' drift).
    cam: vec4<f32>,
    fog_color: vec4<f32>,
    // The sun's light (time of day).
    sun: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_samp: sampler;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) dist: f32,
    @location(3) alpha: f32,
};

@vertex
fn vs_main(
    @location(0) pos: vec3<f32>,
    // In atlas tiles.
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
) -> VOut {
    return terrain_vertex(pos, uv, color);
}

fn terrain_vertex(pos: vec3<f32>, uv: vec2<f32>, color: vec4<f32>) -> VOut {
    var o: VOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    o.uv = uv / vec2<f32>(g.atlas.x, g.atlas.y);
    o.color = pow(color.rgb, vec3<f32>(2.2));
    o.dist = distance(pos, g.cam.xyz);
    o.alpha = color.a;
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
) -> VOut {
    var o = terrain_vertex(pos, vec2<f32>(0.0), color);
    o.uv = uv;
    return o;
}

fn shade(i: VOut, t: vec4<f32>) -> vec4<f32> {
    let lit = t.rgb * i.color * g.sun.rgb;
    let f = clamp((i.dist - g.atlas.z) / (g.atlas.w - g.atlas.z), 0.0, 1.0);
    return vec4<f32>(mix(lit, g.fog_color.rgb, f * f), 1.0);
}

// Solid cubes: no alpha test, so the GPU can drop hidden pixels early.
@fragment
fn fs_opaque(i: VOut) -> @location(0) vec4<f32> {
    return shade(i, textureSample(atlas_tex, atlas_samp, i.uv));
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
        return vec4<f32>(i.color, i.alpha);
    }
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    let f = clamp((i.dist - g.atlas.z) / (g.atlas.w - g.atlas.z), 0.0, 1.0);
    let a = t.a * (1.0 - f * f);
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
    let c = shade(i, t);
    return vec4<f32>(c.rgb, t.a * i.alpha);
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
