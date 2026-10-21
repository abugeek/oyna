// OrchardPane WebGPU Lanczos3 + CAS Retina Scaling Shader

struct ViewportUniforms {
    src_size: vec2<f32>,
    dst_size: vec2<f32>,
    sharpness: f32,
    filter_mode: u32, // 0 = Bilinear, 1 = Bicubic, 2 = Lanczos3 + CAS
};

@group(0) @binding(0) var mac_texture: texture_2d<f32>;
@group(0) @binding(1) var mac_sampler: sampler;
@group(0) @binding(2) var<uniform> uniforms: ViewportUniforms;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex_index: u32) -> VertexOutput {
    var pos = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0)
    );
    var out: VertexOutput;
    let p = pos[vertex_index];
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

const PI: f32 = 3.14159265358979323846;

fn sinc(x: f32) -> f32 {
    let px = PI * x;
    if (abs(px) < 0.0001) {
        return 1.0;
    }
    return sin(px) / px;
}

fn lanczos3_weight(x: f32) -> f32 {
    let ax = abs(x);
    if (ax >= 3.0) {
        return 0.0;
    }
    return sinc(ax) * sinc(ax / 3.0);
}

// 6x6 Lanczos3 2D Resampling Filter
fn sample_lanczos3(uv: vec2<f32>) -> vec4<f32> {
    let tex_coord = uv * uniforms.src_size - vec2<f32>(0.5, 0.5);
    let base = floor(tex_coord);
    let f = tex_coord - base;

    var sum_color = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var sum_weight = 0.0;

    for (var j: i32 = -2; j <= 3; j = j + 1) {
        let wy = lanczos3_weight(f.y - f32(j));
        for (var i: i32 = -2; i <= 3; i = i + 1) {
            let wx = lanczos3_weight(f.x - f32(i));
            let w = wx * wy;
            let sample_uv = (base + vec2<f32>(f32(i), f32(j)) + vec2<f32>(0.5, 0.5)) / uniforms.src_size;
            let col = textureSampleLevel(mac_texture, mac_sampler, clamp(sample_uv, vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0)), 0.0);
            sum_color = sum_color + col * w;
            sum_weight = sum_weight + w;
        }
    }

    if (sum_weight > 0.0001) {
        return sum_color / sum_weight;
    }
    return textureSampleLevel(mac_texture, mac_sampler, uv, 0.0);
}

// Bicubic Catmull-Rom 4x4 Resampling Filter
fn sample_bicubic(uv: vec2<f32>) -> vec4<f32> {
    let inv_src = 1.0 / uniforms.src_size;
    let tc = uv * uniforms.src_size - vec2<f32>(0.5, 0.5);
    let f = fract(tc);
    let tc0 = (floor(tc) + vec2<f32>(0.5, 0.5)) * inv_src;

    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);

    let wl1 = w0 + w1;
    let wl2 = w2 + w3;

    let tc1 = tc0 + (w1 / max(wl1, vec2<f32>(0.0001, 0.0001)) - 1.0) * inv_src;
    let tc2 = tc0 + (w3 / max(wl2, vec2<f32>(0.0001, 0.0001)) + 1.0) * inv_src;

    let c0 = textureSampleLevel(mac_texture, mac_sampler, vec2<f32>(tc1.x, tc1.y), 0.0);
    let c1 = textureSampleLevel(mac_texture, mac_sampler, vec2<f32>(tc2.x, tc1.y), 0.0);
    let c2 = textureSampleLevel(mac_texture, mac_sampler, vec2<f32>(tc1.x, tc2.y), 0.0);
    let c3 = textureSampleLevel(mac_texture, mac_sampler, vec2<f32>(tc2.x, tc2.y), 0.0);

    let row1 = mix(c1, c0, wl1.x);
    let row2 = mix(c3, c2, wl1.x);
    return mix(row2, row1, wl1.y);
}

// Edge-preserving bilateral debanding for 15/16-bit intermediate motion frames
// Smooths 5-bit quantization steps (<= 8/255) on gradients while preserving sharp text and UI edges
fn apply_deband(uv: vec2<f32>, frag_pos: vec2<f32>, base_color: vec4<f32>) -> vec4<f32> {
    let step = 1.5 / uniforms.src_size;
    let n = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(0.0, -step.y), 0.0).rgb;
    let s = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(0.0,  step.y), 0.0).rgb;
    let w = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(-step.x, 0.0), 0.0).rgb;
    let e = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>( step.x, 0.0), 0.0).rgb;

    let avg = (n + s + w + e) * 0.25;
    let diff = abs(base_color.rgb - avg);
    let max_diff = max(diff.r, max(diff.g, diff.b));

    // Only blend within a single 5-bit quantization step (~0.032) so text/UI edges are never blurred
    let smooth_weight = clamp(1.0 - (max_diff / 0.034), 0.0, 1.0);
    let blended = mix(base_color.rgb, avg, smooth_weight * 0.45);

    // Sub-LSB interleaved gradient noise to break residual Mach bands
    let ign = fract(52.9829189 * fract(dot(frag_pos, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
    let dithered = blended + vec3<f32>(ign * (smooth_weight / 512.0));
    return vec4<f32>(clamp(dithered, vec3<f32>(0.0), vec3<f32>(1.0)), base_color.a);
}

// Contrast Adaptive Sharpening (CAS)
fn apply_cas(uv: vec2<f32>, base_color: vec4<f32>) -> vec4<f32> {
    let step = 1.0 / uniforms.src_size;
    let a = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(0.0, -step.y), 0.0).rgb;
    let b = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(-step.x, 0.0), 0.0).rgb;
    let c = base_color.rgb;
    let d = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(step.x, 0.0), 0.0).rgb;
    let e = textureSampleLevel(mac_texture, mac_sampler, uv + vec2<f32>(0.0, step.y), 0.0).rgb;

    let min_rgb = min(c, min(min(a, b), min(d, e)));
    let max_rgb = max(c, max(max(a, b), max(d, e)));

    let sharpness = clamp(uniforms.sharpness, 0.0, 1.0);
    let amp = sqrt(clamp(min(min_rgb, 2.0 - max_rgb) / max(max_rgb, vec3<f32>(0.0001)), vec3<f32>(0.0), vec3<f32>(1.0)));
    let w = amp * (-0.125 * sharpness);

    let filtered = (c + (a + b + d + e) * w) / (1.0 + 4.0 * w);
    return vec4<f32>(clamp(filtered, vec3<f32>(0.0), vec3<f32>(1.0)), base_color.a);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    if (uniforms.filter_mode == 0u) {
        // Bilinear
        return textureSampleLevel(mac_texture, mac_sampler, in.uv, 0.0);
    } else if (uniforms.filter_mode == 1u) {
        // Bicubic Catmull-Rom + Deband
        let bicubic = sample_bicubic(in.uv);
        return apply_deband(in.uv, in.position.xy, bicubic);
    } else {
        // Lanczos3 + Perceptual Deband + CAS
        let lanczos = sample_lanczos3(in.uv);
        let debanded = apply_deband(in.uv, in.position.xy, lanczos);
        if (uniforms.sharpness > 0.0) {
            return apply_cas(in.uv, debanded);
        }
        return debanded;
    }
}
