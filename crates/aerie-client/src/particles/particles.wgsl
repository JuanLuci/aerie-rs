// Particles: camera-facing quads, one instance each, corners made here.

struct Frame {
    view_proj: mat4x4<f32>,
    cam: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    // Fog start and end (blocks).
    fog: vec4<f32>,
    fog_color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> f: Frame;
@group(0) @binding(1) var sheet: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    // Additive, eroded, fog.
    @location(2) mode: vec3<f32>,
};

@vertex
fn fx_vs(
    @builtin(vertex_index) vi: u32,
    @location(0) pos_angle: vec4<f32>,
    @location(1) size_mode: vec4<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) axis: vec4<f32>,
) -> VOut {
    // Two triangles: corners (0,0) (1,0) (0,1), (0,1) (1,0) (1,1).
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let k = corners[vi];
    let c = k - vec2<f32>(0.5, 0.5);
    let pos = pos_angle.xyz;
    var right = f.right.xyz;
    var up = f.up.xyz;
    var q = c;
    if (axis.w > 0.5) {
        // Turned about an axis (upright, or along the motion): its width
        // faces the camera as well as it can.
        up = normalize(axis.xyz);
        let to_cam = f.cam.xyz - pos;
        let r = cross(up, to_cam);
        if (dot(r, r) > 1e-8) {
            right = normalize(r);
        }
    } else {
        let s = sin(pos_angle.w);
        let co = cos(pos_angle.w);
        q = vec2<f32>(c.x * co - c.y * s, c.x * s + c.y * co);
    }
    let world = pos + right * (q.x * size_mode.x) + up * (q.y * size_mode.y);
    var o: VOut;
    o.clip = f.view_proj * vec4<f32>(world, 1.0);
    // The top of the picture is up.
    o.uv = vec2<f32>(mix(uv.x, uv.z, k.x), mix(uv.w, uv.y, k.y));
    o.color = vec4<f32>(pow(color.rgb, vec3<f32>(2.2)), color.a);
    let d = distance(pos, f.cam.xyz);
    let fog = clamp((d - f.fog.x) / max(f.fog.y - f.fog.x, 1.0), 0.0, 1.0);
    o.mode = vec3<f32>(size_mode.z, size_mode.w, fog * fog);
    return o;
}

@fragment
fn fx_fs(i: VOut) -> @location(0) vec4<f32> {
    let t = textureSample(sheet, samp, i.uv);
    var a = t.a * i.color.a;
    if (i.mode.y > 0.5) {
        // Erosion: the opacity is a threshold on the picture's alpha.
        let edge = 1.0 - i.color.a;
        a = smoothstep(edge, edge + 0.08, t.a) * step(0.001, i.color.a);
    }
    var rgb = t.rgb * i.color.rgb;
    if (i.mode.x > 0.5) {
        // Additive light fades in fog rather than turning the fog's colour.
        rgb = rgb * (1.0 - i.mode.z);
    } else {
        rgb = mix(rgb, f.fog_color.rgb, i.mode.z);
    }
    if (a < 0.004) {
        discard;
    }
    return vec4<f32>(rgb * a, a * (1.0 - i.mode.x));
}
