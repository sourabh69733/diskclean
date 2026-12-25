// One shader for every 3D scene of the app. `kind` says what a thing is made of.

struct U {
    vp: mat4x4f,
    light: mat4x4f,
    rays: mat4x4f, // right, up and ahead, as wide as the picture
    eye: vec4f,
    sun: vec4f,      // direction to the sun, strength
    sun_color: vec4f,
    ambient: vec4f,
    bounce: vec4f,
    zenith: vec4f,
    horizon: vec4f,  // color, fog density
    city: vec4f,     // distance between lots, lots a side, front edge (z), scene
    misc: vec4f,     // time, clouds, street lamps, picture height in pixels
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> lit: array<f32>;
@group(0) @binding(2) var icons: texture_2d<f32>;
@group(0) @binding(3) var smooth_: sampler;
@group(1) @binding(0) var shadow: texture_depth_2d;
@group(1) @binding(1) var compare: sampler_comparison;

struct In {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) at: vec4f,     // place, turn
    @location(3) size: vec4f,   // size, kind
    @location(4) color: vec4f,  // color, glow
    @location(5) a: vec4f,
    @location(6) b: vec4f,
};

struct Out {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) local: vec3f,   // in world units, from the middle of the floor
    @location(3) flatn: vec3f,   // normal before turning
    @location(4) @interpolate(flat) size: vec4f,
    @location(5) @interpolate(flat) color: vec4f,
    @location(6) @interpolate(flat) a: vec4f,
    @location(7) @interpolate(flat) b: vec4f,
};

fn place(v: In) -> Out {
    var o: Out;
    let s = sin(v.at.w);
    let c = cos(v.at.w);
    let l = v.pos * v.size.xyz;
    o.local = l;
    o.world = vec3f(l.x * c + l.z * s, l.y, l.z * c - l.x * s) + v.at.xyz;
    let n = normalize(v.normal / max(v.size.xyz, vec3f(1e-4)));
    o.flatn = v.normal;
    o.normal = vec3f(n.x * c + n.z * s, n.y, n.z * c - n.x * s);
    o.size = v.size;
    o.color = v.color;
    o.a = v.a;
    o.b = v.b;
    return o;
}

@vertex fn vs(v: In) -> Out {
    var o = place(v);
    o.clip = u.vp * vec4f(o.world, 1.0);
    return o;
}

@vertex fn vs_shadow(v: In) -> @builtin(position) vec4f {
    return u.light * vec4f(place(v).world, 1.0);
}

fn hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let k = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2f(1.0, 0.0)), k.x), mix(hash(i + vec2f(0.0, 1.0)), hash(i + vec2f(1.0, 1.0)), k.x), k.y);
}

fn fbm(p: vec2f) -> f32 {
    return noise(p) * 0.5 + noise(p * 2.1 + 7.0) * 0.27 + noise(p * 4.3 + 3.0) * 0.15 + noise(p * 8.7) * 0.08;
}

fn sky(d: vec3f) -> vec3f {
    let up = clamp(d.y, 0.0, 1.0);
    var c = mix(u.horizon.rgb, u.zenith.rgb, pow(up, 0.45));
    let s = max(dot(d, u.sun.xyz), 0.0);
    c += u.sun_color.rgb * (pow(s, 6.0) * 0.18 + pow(s, 60.0) * 0.5 + smoothstep(0.9994, 0.9997, s) * 4.0);
    return c;
}

/// The sky with stars and clouds, for the background only.
fn full_sky(d: vec3f) -> vec3f {
    // A dark room: no edge where the floor ends, no clouds.
    if u.city.w > 0.5 {
        return u.zenith.rgb * smoothstep(0.0, 0.7, d.y);
    }
    var c = sky(d);
    // Hills on the horizon.
    let turn = atan2(d.z, d.x) * 3.0;
    if u.city.w < 0.5 {
        for (var k = 0; k < 2; k++) {
            let f = f32(k);
            let edge = (0.105 - 0.05 * f) * (0.35 + fbm(vec2f(turn * (1.0 + f) + 20.0 * f, 3.0 + f)));
            if d.y < edge {
                // Mist at their feet, where the ground ends.
                let foot = sky(normalize(vec3f(d.x, 0.001, d.z)));
                let hill = mix(u.horizon.rgb, u.zenith.rgb * 0.8 + u.ambient.rgb * 0.10, 0.45 + 0.2 * f) * 0.85;
                c = mix(foot, hill, smoothstep(-0.02, edge * 0.95, d.y));
            }
        }
    }
    if d.y > 0.03 {
        let g = d.xz / (d.y + 0.12);
        let cloud = smoothstep(0.62 - u.misc.y * 0.4, 0.95, fbm(g * 1.3 + u.misc.x * 0.004)) * smoothstep(0.0, 0.12, d.y);
        let s = max(dot(d, u.sun.xyz), 0.0);
        c = mix(c, u.horizon.rgb * 0.75 + u.sun_color.rgb * (0.10 + 0.35 * pow(s, 4.0)), cloud * 0.75);
        let k = floor(d * 190.0);
        let star = hash(k.xy + k.z * 17.0);
        c += vec3f(0.8, 0.9, 1.0) * step(0.9978, star) * smoothstep(0.08, 0.5, d.y) * (1.0 - cloud) * 0.6;
    }
    return c;
}

fn shade(world: vec3f, n: vec3f) -> f32 {
    let q = u.light * vec4f(world + n * 0.02, 1.0);
    let uv = q.xy * vec2f(0.5, -0.5) + 0.5;
    if any(uv < vec2f(0.001)) || any(uv > vec2f(0.999)) || q.z > 1.0 {
        return 1.0;
    }
    var s = 0.0;
    let t = 1.0 / 2048.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            s += textureSampleCompareLevel(shadow, compare, uv + vec2f(f32(x), f32(y)) * t * 1.3, q.z - 0.0012);
        }
    }
    return s / 9.0;
}

fn light(albedo: vec3f, n: vec3f, world: vec3f, ground: f32) -> vec3f {
    let sun = max(dot(n, u.sun.xyz), 0.0) * shade(world, n) * u.sun.w;
    let sky_part = mix(u.bounce.rgb, u.ambient.rgb, n.y * 0.5 + 0.5);
    return albedo * (u.sun_color.rgb * sun + sky_part * ground);
}

fn haze(c: vec3f, world: vec3f) -> vec3f {
    let v = world - u.eye.xyz;
    let f = 1.0 - exp(-pow(length(v) * u.horizon.w, 1.6));
    return mix(c, sky(normalize(vec3f(v.x, max(v.y, 0.0) + 0.001, v.z))), clamp(f, 0.0, 1.0));
}

fn aa(d: f32, w: f32) -> f32 {
    return smoothstep(-w, w, d);
}

/// Light of a street lamp near `p`; lamps stand at the corners of each lot.
fn lamps(p: vec2f, pitch: f32) -> f32 {
    let q = (fract(p / pitch + 0.5) - 0.5) * pitch;
    let e = pitch * 0.5 - 0.32;
    let a = q - vec2f(e);
    let b = q + vec2f(e);
    return exp(-dot(a, a) * 14.0) + exp(-dot(b, b) * 14.0);
}

fn town_ground(world: vec3f) -> vec4f {
    let pitch = u.city.x;
    let half_ = u.city.y * pitch * 0.5;
    let p = world.xz;
    let w = max(fwidth(p.x) + fwidth(p.y), 1e-4);
    // Meadow.
    let g = fbm(p * 0.7);
    var c = mix(vec3f(0.040, 0.100, 0.026), vec3f(0.095, 0.155, 0.040), g) * (0.8 + 0.4 * noise(p * 14.0));
    var glow = 0.0;
    let in_town = max(max(abs(p.x) - half_ - 0.31, -p.y - half_ - 0.31), p.y - u.city.z);
    let town = 1.0 - aa(in_town, w);
    if town > 0.0 {
        let q = (fract(p / pitch + 0.5) - 0.5) * pitch; // from the middle of the lot
        let e = max(abs(q.x), abs(q.y));
        let lot = pitch * 0.5 - 0.26;      // edge of the pavement
        let street = aa(e - lot, w);
        let id = floor(p / pitch + 0.5);
        // Pavement slabs.
        let slab = 0.93 + 0.12 * hash(floor(p * 9.0)) - 0.10 * (1.0 - aa(min(fract(p.x * 9.0), fract(p.y * 9.0)) - 0.05, w * 9.0)) * (1.0 - smoothstep(0.02, 0.05, w));
        let pave = vec3f(0.23, 0.225, 0.22) * slab;
        // Asphalt with worn tracks and markings.
        var road = vec3f(0.050, 0.052, 0.058) * (0.8 + 0.4 * noise(p * 21.0)) * (0.9 + 0.2 * noise(p * 1.7));
        let along = abs(q) - lot; // distance into the street, on each axis
        let mid = pitch * 0.5 - lot;
        let cross_ = along.x > 0.0 && along.y > 0.0;
        if !cross_ {
            let across = select(along.y, along.x, along.x > along.y);
            let way = select(p.x, p.y, along.x > along.y);
            let off = select(abs(q.x), abs(q.y), along.x > along.y);
            let dash = aa(fract(way * 3.6) - 0.45, w * 3.6);
            let line = 1.0 - aa(abs(across - mid) - 0.008, w * 0.7);
            road = mix(road, vec3f(0.75, 0.68, 0.45), line * dash * 0.75 * (1.0 - aa(off - lot + 0.14, w)));
            // Zebra crossing.
            let z = aa(off - lot + 0.11, w) * (1.0 - aa(off - lot + 0.02, w));
            let bars = aa(abs(fract(across * 13.0) - 0.5) - 0.25, w * 13.0);
            road = mix(road, vec3f(0.62), z * bars * 0.8);
        }
        let kerb = 1.0 - aa(abs(e - lot) - 0.012, w * 0.6);
        var t = mix(pave, road, street);
        t = mix(t, vec3f(0.36), kerb * 0.6);
        // A lot without a building is a park.
        c = mix(c, t, town);
        glow = lamps(p, pitch) * town * u.misc.z;
    }
    return vec4f(c, glow);
}

/// A circuit board: green lacquer with copper traces.
fn board(world: vec3f) -> vec4f {
    let p = world.xz;
    let w = max(fwidth(p.x) + fwidth(p.y), 1e-4);
    var c = vec3f(0.010, 0.045, 0.050) * (0.85 + 0.3 * noise(p * 3.0));
    let cell = floor(p * 3.0);
    let f = fract(p * 3.0) - 0.5;
    let h = hash(cell);
    var d = 1.0;
    if h < 0.33 { d = abs(f.x); } else if h < 0.66 { d = abs(f.y); } else if h < 0.83 { d = abs(length(f - vec2f(0.5)) - 0.5); } else { d = abs(length(f + vec2f(0.5)) - 0.5); }
    let trace = 1.0 - aa(d - 0.035, w * 3.0);
    c = mix(c, vec3f(0.03, 0.14, 0.13), trace * 0.8);
    let via = 1.0 - aa(length(f) - 0.10, w * 3.0);
    c = mix(c, vec3f(0.55, 0.38, 0.14), via * step(0.86, hash(cell + 9.0)));
    return vec4f(c, 0.0);
}

struct Wall {
    color: vec3f,
    glow: vec3f,
    glass: f32,
};

/// Front of a tower. a: processes, first light, packed-away height, seed.
/// b: average light, logo number, logo there, height of this part's floor.
fn facade(o: Out) -> Wall {
    var r: Wall;
    let n = o.flatn;
    let side = abs(n.x) > 0.5;
    let width = select(o.size.x, o.size.z, side);
    let x = select(o.local.x * sign(n.z), -o.local.z * sign(n.x), side) + width * 0.5;
    let y = o.local.y;
    let seed = o.a.w;
    let style = floor(fract(seed * 7.31) * 4.0);
    let cols = max(floor(width / select(0.105, 0.085, style == 0.0)), 3.0);
    let floor_h = select(0.115, 0.135, style == 0.0);
    let rows = max(floor(o.size.y / floor_h), 1.0);
    let cell = vec2f(x / width * cols, y / o.size.y * rows);
    let id = floor(cell);
    let f = fract(cell);
    let w = max(fwidth(cell), vec2f(1e-4));

    var wall = o.color.rgb;
    var pane = vec4f(0.14, 0.86, 0.20, 0.84);
    if style == 0.0 { pane = vec4f(0.05, 0.95, 0.07, 0.93); wall = wall * 0.55 + 0.02; }
    if style == 1.0 { pane = vec4f(0.22, 0.78, 0.12, 0.88); wall = mix(wall, vec3f(0.42, 0.39, 0.35), 0.62); }
    if style == 2.0 { pane = vec4f(0.18, 0.82, 0.24, 0.80); wall = mix(wall, vec3f(0.30, 0.17, 0.12), 0.55) * (0.9 + 0.2 * step(0.5, fract(y * 38.0))); }
    if style == 3.0 { pane = vec4f(0.02, 0.98, 0.30, 0.86); wall = mix(wall, vec3f(0.55, 0.56, 0.58), 0.55); }
    wall *= 0.92 + 0.16 * noise(vec2f(x, y + seed * 9.0) * 5.0);

    let packed = 1.0 - aa(y + o.b.w - o.a.z, 0.01);
    var m = aa(f.x - pane.x, w.x) * (1.0 - aa(f.x - pane.y, w.x)) * aa(f.y - pane.z, w.y) * (1.0 - aa(f.y - pane.w, w.y));
    // Too far away to see single windows: their average.
    let far = smoothstep(0.35, 0.9, max(w.x, w.y));
    m = mix(m, (pane.y - pane.x) * (pane.w - pane.z), far);
    // The ground floor is an entrance.
    let face = select(select(0.0, 1.0, n.z < 0.0), select(2.0, 3.0, n.x < 0.0), side);
    let key = vec2f(id.x + face * 31.0 + seed * 57.0, id.y + floor(o.b.w * 13.0));
    let h = hash(key);
    let many = max(o.a.x, 1.0);
    let on = mix(lit[u32(o.a.y) + u32(min(floor(h * many), many - 1.0))], o.b.x, far);
    let h2 = hash(key + 91.7);
    let warm = mix(vec3f(1.0, 0.62, 0.26), vec3f(1.0, 0.86, 0.62), h2);
    let lampc = mix(warm, vec3f(0.62, 0.82, 1.0), step(0.86, h2));
    // Brighter near the ceiling, with a curtain now and then.
    let room = (0.55 + 0.6 * f.y) * (0.7 + 0.6 * hash(key + 13.0)) * mix(1.0, 0.45, step(0.72, hash(key + 5.0)) * step(0.55, f.x));
    r.glass = m * (1.0 - packed);
    r.color = mix(wall, vec3f(0.018, 0.024, 0.036), m);
    r.glow = lampc * m * on * mix(room, 0.9, far) * 2.3 * (1.0 - packed);
    // Packed-away memory: shutters down.
    let slats = 0.75 + 0.25 * step(0.5, fract(y * 46.0));
    let shut = mix(vec3f(0.125, 0.125, 0.135), vec3f(0.21, 0.21, 0.225) * mix(slats, 0.87, far), m);
    // They keep some of the app's color.
    r.color = mix(r.color, mix(shut, wall * mix(0.55, 0.95, m) * slats, 0.45), packed);
    // Ledge between floors, and the edge of the roof.
    r.color *= 1.0 - 0.25 * (1.0 - aa(f.y - 0.05, w.y)) * (1.0 - far);

    // Heat: the walls glow like embers, most near the ground. b.z holds the
    // logo flag (0 or 1) plus 0.4 times the heat.
    let hot = fract(o.b.z) * 2.5;
    let high = y + o.b.w;
    let ember = hot * (0.30 + 0.70 * exp(-high * 1.1)) * (0.75 + 0.5 * noise(vec2f(x * 3.0, high * 3.0)));
    r.color = mix(r.color, vec3f(0.42, 0.07, 0.02), ember * 0.75 * (1.0 - 0.6 * m));
    r.glow += vec3f(1.0, 0.17, 0.02) * ember * mix(1.0, 0.25, m) * 0.9;

    if o.b.z > 0.5 {
        let s = min(width * 0.62, o.size.y * 0.6);
        let q = vec2f(x - width * 0.5, o.size.y - 0.07 - s * 0.5 - y) / s + 0.5;
        if all(q > vec2f(-0.08)) && all(q < vec2f(1.08)) {
            let k = o.b.y;
            let t = (vec2f(k % 8.0, floor(k / 8.0)) + clamp(q, vec2f(0.01), vec2f(0.99))) / 8.0;
            let c = textureSampleLevel(icons, smooth_, t, clamp(log2(fwidth(q.y) * 128.0 + 0.001), 0.0, 4.0));
            let inq = step(0.0, q.x) * step(q.x, 1.0) * step(0.0, q.y) * step(q.y, 1.0);
            let a = c.a * inq;
            r.color = mix(r.color, c.rgb * 0.5, a);
            r.glow = mix(r.glow * (1.0 - 0.9 * a), c.rgb * 0.75, a);
            r.glass *= 1.0 - a;
        }
    }
    return r;
}

@fragment fn fs(o: Out) -> @location(0) vec4f {
    let kind = i32(o.size.w + 0.5);
    let n = normalize(o.normal);
    let view = normalize(u.eye.xyz - o.world);
    // Corners near the ground get less light from the sky.
    let ground = mix(0.45, 1.0, smoothstep(0.0, 0.5, o.world.y));
    var c = o.color.rgb;
    var glow = o.color.rgb * o.color.a;

    if kind == 1 {
        if o.flatn.y > 0.5 {
            // Flat roof with a rim.
            let e = max(abs(o.local.x) / o.size.x, abs(o.local.z) / o.size.z);
            c = mix(vec3f(0.15, 0.15, 0.16), o.color.rgb * 0.6 + 0.08, step(0.45, e)) * (0.85 + 0.3 * noise(o.world.xz * 16.0));
            c = light(c, n, o.world, 1.0);
        } else {
            let w = facade(o);
            c = light(w.color, n, o.world, ground);
            let r = reflect(-view, n);
            let f = 0.06 + 0.7 * pow(1.0 - max(dot(view, n), 0.0), 4.0);
            c += sky(vec3f(r.x, abs(r.y), r.z)) * f * w.glass * mix(0.5, 1.0, ground);
            c += w.glow + o.color.rgb * o.color.a * (1.0 - w.glass);
        }
        return vec4f(haze(c, o.world), 1.0);
    }
    if kind == 16 {
        // Floor boards, a little polished.
        let p = o.world.xz;
        let w = max(fwidth(p.x) + fwidth(p.y), 1e-4);
        let row = floor(p.y * 3.0);
        let id = vec2f(floor(p.x * 0.6 + hash(vec2f(row, 3.0)) * 5.0), row);
        c *= (0.7 + 0.45 * hash(id)) * (0.85 + 0.3 * noise(vec2f(p.x * 3.0, p.y * 40.0)));
        c *= 1.0 - 0.6 * (1.0 - aa(abs(fract(p.y * 3.0) - 0.5) * -1.0 + 0.48, w * 3.0)) * (1.0 - smoothstep(0.02, 0.2, w));
        c = light(c, n, o.world, 1.0);
        // The room ends in the dark.
        c *= 1.0 - smoothstep(4.5, 13.0, length(p));
        return vec4f(c, 1.0);
    }
    if kind == 2 || kind == 9 {
        var g: vec4f;
        if kind == 2 { g = town_ground(o.world); } else { g = board(o.world); }
        c = light(g.rgb, n, o.world, 1.0) + g.rgb * vec3f(1.0, 0.62, 0.28) * g.a * 4.5;
        return vec4f(haze(c, o.world), 1.0);
    }
    if kind == 3 {
        return vec4f(haze(glow, o.world), 1.0);
    }
    if kind == 4 && abs(o.flatn.y) < 0.5 {
        // A small house: a.x how lit, a.w seed.
        let side = abs(o.flatn.x) > 0.5;
        let width = select(o.size.x, o.size.z, side);
        let x = select(o.local.x, o.local.z, side) / width + 0.5;
        let y = o.local.y / o.size.y;
        let k = fract(x * 2.0);
        let w = max(fwidth(x * 2.0), 1e-4);
        var m = aa(k - 0.28, w) * (1.0 - aa(k - 0.72, w)) * aa(y - 0.35, w) * (1.0 - aa(y - 0.78, w));
        let bar = 1.0 - (1.0 - aa(abs(k - 0.5) - 0.025, w)) * 0.8;
        c = light(mix(c * (0.92 + 0.1 * step(0.5, fract(o.local.y * 60.0))), vec3f(0.03, 0.04, 0.06), m), n, o.world, ground);
        c += vec3f(1.0, 0.66, 0.30) * m * bar * o.a.x * 2.0;
        return vec4f(haze(c, o.world), 1.0);
    }
    if kind == 5 {
        // Roof tiles.
        c *= 0.8 + 0.3 * step(0.4, fract(o.local.y * 55.0)) + 0.15 * hash(floor(o.world.xz * 30.0));
    }
    if kind == 6 {
        // Leaves.
        c *= 0.6 + 0.8 * noise(o.world.xz * 22.0 + o.world.y * 31.0);
        c += c * max(dot(-view, u.sun.xyz), 0.0) * 0.5;
    }
    if kind == 8 && abs(o.flatn.y) < 0.5 {
        // Warehouse: ribbed walls, and lit gates in front.
        let side = abs(o.flatn.x) > 0.5;
        let x = select(o.local.x, o.local.z, side);
        c *= 0.82 + 0.18 * step(0.5, fract(x * 24.0));
        if !side && o.local.y < 0.36 {
            let k = fract(x * 1.6 + 0.5);
            let gate = step(0.2, k) * step(k, 0.8);
            c = mix(c, vec3f(0.10, 0.10, 0.11) * (0.8 + 0.4 * step(0.5, fract(o.local.y * 30.0))), gate);
            glow += vec3f(1.0, 0.7, 0.35) * gate * o.a.x * (0.25 + 0.75 * smoothstep(0.36, 0.0, o.local.y));
        }
    }
    if kind == 10 {
        // A block of the chip. a.x: how busy, a.y: cells a side.
        let q = o.local.xz / o.size.xz + 0.5;
        if o.flatn.y > 0.5 {
            let cells = max(o.a.y, 1.0);
            let f = fract(q * vec2f(cells * o.size.x / o.size.z, cells));
            let id = floor(q * vec2f(cells * o.size.x / o.size.z, cells));
            let w = max(fwidth(q.x * cells), 1e-4);
            let rim = min(min(f.x, 1.0 - f.x), min(f.y, 1.0 - f.y));
            let gap = aa(rim - 0.08, w);
            let edge = min(min(q.x, 1.0 - q.x) * o.size.x, min(q.y, 1.0 - q.y) * o.size.z);
            let border = 1.0 - smoothstep(0.0, 0.05, edge - 0.02);
            // Cells light up as the block gets busier.
            let h = hash(id + o.a.w * 31.0);
            let phase = 0.65 + 0.35 * sin(u.misc.x * (2.0 + 3.0 * h) + h * 40.0);
            let on = smoothstep(h - 0.05, h + 0.05, o.a.x * 1.1) * phase;
            c = light(mix(vec3f(0.02, 0.022, 0.03), vec3f(0.07, 0.075, 0.09) + o.color.rgb * 0.05, gap), n, o.world, 1.0);
            c += o.color.rgb * (gap * on * 1.5 + border * (0.35 + 0.9 * o.a.x) + gap * 0.03);
            let r = reflect(-view, n);
            c += sky(vec3f(r.x, abs(r.y), r.z)) * 0.10;
            return vec4f(haze(c, o.world), 1.0);
        }
        glow = o.color.rgb * (0.10 + 0.5 * o.a.x) * smoothstep(0.0, o.size.y, o.local.y);
        c = vec3f(0.05, 0.05, 0.06);
    }
    if kind == 13 {
        return vec4f(haze(o.color.rgb * (0.12 + 5.0 * u.misc.z), o.world), 1.0);
    }
    if kind == 14 && o.flatn.y > 0.5 {
        let wave = vec3f(noise(o.world.xz * 26.0) - 0.5, 14.0, noise(o.world.zx * 26.0) - 0.5);
        let r = reflect(-view, normalize(wave));
        c = c * 0.35 + sky(vec3f(r.x, abs(r.y), r.z)) * 0.75;
        return vec4f(haze(c, o.world), 1.0);
    }
    if kind == 15 {
        // Stripes of cloth, lit by the burner from below.
        let turn = atan2(o.local.z, o.local.x) / 6.2832;
        let stripe = step(0.5, fract(turn * 6.0));
        c = mix(c, vec3f(0.92, 0.88, 0.80), stripe * 0.85);
        glow = c * o.color.a * (1.6 - 1.2 * o.local.y / o.size.y);
    }
    if kind == 11 {
        // The picture on a screen.
        let q = vec2f(o.local.x / o.size.x + 0.5, o.local.y / o.size.y);
        if abs(o.flatn.z) > 0.5 && all(q > vec2f(0.03)) && all(q < vec2f(0.97)) {
            let t = u.misc.x * o.a.x;
            let v = 0.5 + 0.5 * sin(vec3f(q.x * 5.0 + t, q.y * 4.0 - t * 0.7, (q.x + q.y) * 3.0 + t * 0.4) + vec3f(0.0, 2.0, 4.0));
            c = v * vec3f(0.3, 0.5, 0.9) + 0.08;
            return vec4f(haze(c * 1.3, o.world), 1.0);
        }
    }
    if kind == 12 {
        // Metal.
        let r = reflect(-view, n);
        c = light(c * 0.5, n, o.world, ground) + sky(vec3f(r.x, abs(r.y), r.z)) * c * 0.9;
        return vec4f(haze(c + glow, o.world), 1.0);
    }
    c = light(c, n, o.world, ground) + glow;
    return vec4f(haze(c, o.world), 1.0);
}

// See-through things: light beams, soft shadows, rings, ribbons of light.
@fragment fn fs_soft(o: Out) -> @location(0) vec4f {
    let kind = i32(o.size.w + 0.5);
    let q = o.local.xz / o.size.xz * 2.0;
    if kind == 20 {
        // Beam: fades upwards and at its rim.
        let n = normalize(o.normal);
        let view = normalize(u.eye.xyz - o.world);
        let rim = pow(abs(dot(n, view)), 1.5);
        let up = 1.0 - o.local.y / o.size.y;
        return vec4f(o.color.rgb * o.color.a * rim * up * up, 0.0);
    }
    if kind == 21 {
        let d = max(abs(q.x), abs(q.y));
        return vec4f(0.0, 0.0, 0.0, o.color.a * smoothstep(1.0, 0.55, d));
    }
    if kind == 22 {
        // Ring that grows with a.x from 0 to 1.
        let d = abs(length(q) - o.a.x) / 0.10;
        return vec4f(o.color.rgb * o.color.a * exp(-d * d) * (1.0 - o.a.x), 0.0);
    }
    if kind == 23 {
        let d = length(q);
        return vec4f(o.color.rgb * o.color.a * pow(max(1.0 - d, 0.0), 2.0), 0.0);
    }
    if kind == 24 {
        // Ribbon along z with light running at speed a.x.
        let across = 1.0 - abs(q.x);
        let run = pow(0.5 + 0.5 * sin(o.local.z * o.a.y - u.misc.x * o.a.x + o.a.w), 6.0);
        return vec4f(o.color.rgb * o.color.a * across * (0.25 + run), 0.0);
    }
    return vec4f(o.color.rgb * o.color.a, o.color.a);
}

struct Quad {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
};

@vertex fn vs_quad(@builtin(vertex_index) i: u32) -> Quad {
    var o: Quad;
    let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    o.clip = vec4f(p * 2.0 - 1.0, 1.0, 1.0);
    o.uv = vec2f(p.x, 1.0 - p.y);
    return o;
}

@fragment fn fs_sky(o: Quad) -> @location(0) vec4f {
    let q = o.uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0);
    return vec4f(full_sky(normalize(u.rays[0].xyz * q.x + u.rays[1].xyz * q.y + u.rays[2].xyz)), 1.0);
}
