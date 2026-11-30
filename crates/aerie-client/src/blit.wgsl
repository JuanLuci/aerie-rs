// Stretches the world, drawn at a lower resolution, onto the frame.
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct B {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> B {
    // One triangle that covers the frame.
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: B;
    o.clip = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

@fragment
fn fs(i: B) -> @location(0) vec4<f32> {
    return textureSample(src, samp, i.uv);
}
