struct Globals {
    view_proj: mat4x4<f32>,
    // Atlas columns and rows, fog start and end (blocks).
    atlas: vec4<f32>,
    cam: vec4<f32>,
    fog_color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var atlas_tex: texture_2d<f32>;
@group(0) @binding(2) var atlas_samp: sampler;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) dist: f32,
};

@vertex
fn vs_main(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tile: u32,
    @location(3) color: vec4<f32>,
) -> VOut {
    let cols = u32(g.atlas.x);
    let t = vec2<f32>(f32(tile % cols), f32(tile / cols));
    var o: VOut;
    o.clip = g.view_proj * vec4<f32>(pos, 1.0);
    // Stay half a texel inside the tile so neighbours do not bleed in.
    let inset = 0.5 / 32.0;
    let local = mix(vec2<f32>(inset), vec2<f32>(1.0 - inset), uv);
    o.uv = (t + local) / vec2<f32>(g.atlas.x, g.atlas.y);
    o.color = pow(color.rgb, vec3<f32>(2.2));
    o.dist = distance(pos, g.cam.xyz);
    return o;
}

@fragment
fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    let t = textureSample(atlas_tex, atlas_samp, i.uv);
    if (t.a < 0.5) {
        discard;
    }
    let lit = t.rgb * i.color;
    let f = clamp((i.dist - g.atlas.z) / (g.atlas.w - g.atlas.z), 0.0, 1.0);
    return vec4<f32>(mix(lit, g.fog_color.rgb, f), 1.0);
}

// The touch controls and the menus: coloured shapes in clip space, each
// vertex pointing into the UI atlas (a solid block for flat shapes, glyph
// and corner coverage for the rest); the colour is multiplied by coverage.
@group(1) @binding(0) var ui_tex: texture_2d<f32>;
@group(1) @binding(1) var ui_samp: sampler;
// The touch controls' pictures (RGBA): a vertex samples them when its u is
// 2 or more (touch/art.rs, SHEET_U), tinted by its colour.
@group(1) @binding(2) var icon_tex: texture_2d<f32>;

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
    if (i.uv.x >= 2.0) {
        return pic * i.color;
    }
    return vec4<f32>(i.color.rgb, i.color.a * cov);
}
