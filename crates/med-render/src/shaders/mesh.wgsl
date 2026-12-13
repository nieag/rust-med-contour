struct MeshUniforms {
    mvp: mat4x4<f32>,
    light_dir: vec4<f32>,
    cam_pos: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: MeshUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
}

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.mvp * vec4<f32>(in.pos, 1.0);
    out.world_pos = in.pos;
    out.normal = in.normal;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Unlit wireframe path when normal length is near zero
    let n_len = length(in.normal);
    if (n_len < 0.05) {
        return in.color;
    }
    let n = in.normal / n_len;
    let l1 = normalize(u.light_dir.xyz);
    let l2 = normalize(vec3<f32>(-0.5, -0.7, 0.35));
    let v = normalize(u.cam_pos.xyz - in.world_pos);
    let h1 = normalize(l1 + v);

    let ndl1 = max(dot(n, l1), 0.0);
    let ndl2 = max(dot(n, l2), 0.0) * 0.35;
    let hemi = 0.22 + 0.10 * (n.z * 0.5 + 0.5);
    let spec = pow(max(dot(n, h1), 0.0), 28.0) * 0.28;
    let fresnel = pow(1.0 - max(dot(n, v), 0.0), 2.5) * 0.16;

    let shaded = in.color.rgb * (hemi + ndl1 * 0.72 + ndl2) + vec3<f32>(spec + fresnel);
    return vec4<f32>(clamp(shaded, vec3<f32>(0.0), vec3<f32>(1.0)), in.color.a);
}
