struct Uniforms {
    // x = window_center, y = window_width, z = tex_w, w = tex_h
    u0: vec4<f32>,
    // x = crosshair_u, y = crosshair_v, z = show_crosshair (0/1), w = scale_x
    u1: vec4<f32>,
    // x = scale_y, y = overlay_enabled (0/1), z = reserved, w = reserved
    u2: vec4<f32>,
}

@group(0) @binding(0) var<uniform> params: Uniforms;
@group(0) @binding(1) var hu_tex: texture_2d<f32>;
@group(0) @binding(2) var overlay_tex: texture_2d<f32>;
@group(0) @binding(3) var overlay_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    // Fullscreen triangle covering [-1, 1] x [-1, 1]
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32(vid & 2u) * 2 - 1);
    var out: VsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>((x + 1.0) * 0.5, (1.0 - y) * 0.5);
    return out;
}

fn sample_hu_bilinear(u_norm: f32, v_norm: f32, w: f32, h: f32) -> f32 {
    let fx = clamp(u_norm, 0.0, 1.0) * max(w - 1.0, 0.0);
    let fy = clamp(v_norm, 0.0, 1.0) * max(h - 1.0, 0.0);
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let x1 = min(x0 + 1, i32(w) - 1);
    let y1 = min(y0 + 1, i32(h) - 1);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);

    let v00 = textureLoad(hu_tex, vec2<i32>(x0, y0), 0).r;
    let v10 = textureLoad(hu_tex, vec2<i32>(x1, y0), 0).r;
    let v01 = textureLoad(hu_tex, vec2<i32>(x0, y1), 0).r;
    let v11 = textureLoad(hu_tex, vec2<i32>(x1, y1), 0).r;

    let a = mix(v00, v10, tx);
    let b = mix(v01, v11, tx);
    return mix(a, b, ty);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let scale_x = max(params.u1.w, 1e-4);
    let scale_y = max(params.u2.x, 1e-4);
    let u_norm = (in.uv.x - 0.5) / scale_x + 0.5;
    let v_norm = (in.uv.y - 0.5) / scale_y + 0.5;

    if (u_norm < 0.0 || u_norm > 1.0 || v_norm < 0.0 || v_norm > 1.0) {
        return vec4<f32>(0.043, 0.059, 0.078, 1.0);
    }

    let w = params.u0.z;
    let h = params.u0.w;
    let hu = sample_hu_bilinear(u_norm, v_norm, w, h);

    let wc = params.u0.x;
    let ww = max(params.u0.y, 1.0);
    let g = clamp((hu - (wc - 0.5 * ww)) / ww, 0.0, 1.0);
    var rgb = vec3<f32>(g, g, g);

    let ov = textureSampleLevel(
        overlay_tex,
        overlay_sampler,
        clamp(vec2<f32>(u_norm, v_norm), vec2<f32>(0.0), vec2<f32>(1.0)),
        0.0
    );
    if (params.u2.y > 0.5 && ov.a > 0.001) {
        rgb = mix(rgb, ov.rgb, ov.a);
    }

    // Subtle 1-texel slice frame border
    let px = u_norm * w;
    let py = v_norm * h;
    if (px < 0.7 || px > w - 0.7 || py < 0.7 || py > h - 0.7) {
        rgb = mix(rgb, vec3<f32>(0.22, 0.28, 0.36), 0.7);
    }

    // Crisp teal crosshair with center gap
    if (params.u1.z > 0.5) {
        let dx = abs(u_norm - params.u1.x) * w;
        let dy = abs(v_norm - params.u1.y) * h;
        let on_v = dx < 0.55 && dy > 3.5;
        let on_h = dy < 0.55 && dx > 3.5;
        if (on_v || on_h) {
            rgb = mix(rgb, vec3<f32>(0.18, 0.83, 0.75), 0.85);
        }
    }

    return vec4<f32>(rgb, 1.0);
}
