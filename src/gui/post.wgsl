// Glow, depth blur and tones, after the scene is drawn.
struct P { a: vec4f }; // texel size, step, picture ready for a linear target

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> p: P;
@group(0) @binding(3) var glow: texture_2d<f32>;

struct Quad {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
};

@vertex fn vs(@builtin(vertex_index) i: u32) -> Quad {
    var o: Quad;
    let q = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    o.clip = vec4f(q * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2f(q.x, 1.0 - q.y);
    return o;
}

fn tap(uv: vec2f) -> vec3f {
    return min(textureSampleLevel(src, samp, uv, 0.0).rgb, vec3f(20.0));
}

@fragment fn down(o: Quad) -> @location(0) vec4f {
    let t = p.a.xy;
    var c = tap(o.uv) * 0.25;
    c += (tap(o.uv + t * vec2f(1.0, 1.0)) + tap(o.uv + t * vec2f(-1.0, 1.0)) + tap(o.uv + t * vec2f(1.0, -1.0)) + tap(o.uv - t)) * 0.125;
    c += (tap(o.uv + t * vec2f(2.0, 0.0)) + tap(o.uv - t * vec2f(2.0, 0.0)) + tap(o.uv + t * vec2f(0.0, 2.0)) + tap(o.uv - t * vec2f(0.0, 2.0))) * 0.0625;
    return vec4f(c, 1.0);
}

@fragment fn up(o: Quad) -> @location(0) vec4f {
    let t = p.a.xy;
    var c = tap(o.uv) * 0.25;
    c += (tap(o.uv + vec2f(t.x, 0.0)) + tap(o.uv - vec2f(t.x, 0.0)) + tap(o.uv + vec2f(0.0, t.y)) + tap(o.uv - vec2f(0.0, t.y))) * 0.125;
    c += (tap(o.uv + t) + tap(o.uv - t) + tap(o.uv + vec2f(t.x, -t.y)) + tap(o.uv + vec2f(-t.x, t.y))) * 0.0625;
    return vec4f(c, 1.0);
}

fn tone(x: vec3f) -> vec3f {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
}

@fragment fn finish(o: Quad) -> @location(0) vec4f {
    var c = tap(o.uv);
    let g = textureSampleLevel(glow, samp, o.uv, 0.0).rgb;
    c = mix(c, g, 0.16) + max(g - 0.25, vec3f(0.0)) * 0.22;
    c *= 1.0 - 0.30 * pow(length((o.uv - 0.5) * vec2f(1.0, 0.9)) * 1.25, 3.0);
    c = tone(c * 1.15);
    if p.a.w < 0.5 {
        c = pow(c, vec3f(1.0 / 2.2));
    }
    // A little grain hides steps in the dark sky.
    let n = fract(sin(dot(o.clip.xy, vec2f(12.9898, 78.233))) * 43758.547);
    return vec4f(c + (n - 0.5) / 160.0, 1.0);
}
