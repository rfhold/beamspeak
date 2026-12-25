// The standard material, with dots that stay where they are in the world.

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
};

struct Dots {
    // How brightly they glow by themselves is in the last part.
    color: vec4<f32>,
    pitch: f32,
    // As a part of the pitch. Without one there are no dots.
    radius: f32,
    // The part of them that is lit.
    lit: f32,
    // The color of edges, as seen from the camera.
    rim: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> dots: Dots;

fn random(cell: vec2<f32>) -> f32 {
    return fract(sin(dot(cell, vec2(12.9898, 78.233))) * 43758.547);
}

// How much of this point is dot, from 0 to 1.
fn coverage(at: vec3<f32>, normal: vec3<f32>) -> f32 {
    let size = fwidth(at);
    let n = abs(normal);
    var flat = vec4(at.xy, size.xy);
    if n.y > n.x && n.y > n.z {
        flat = vec4(at.xz, size.xz);
    } else if n.x > n.z {
        flat = vec4(at.zy, size.zy);
    }
    flat /= dots.pitch;
    let cell = floor(flat.xy);
    let pixel = max(max(flat.z, flat.w), 0.001);
    let distance = length(flat.xy - cell - 0.5);
    let sharp = 1.0 - smoothstep(dots.radius - pixel * 0.7, dots.radius + pixel * 0.7, distance);
    // Dots too small to tell apart become an even tone.
    let even = 3.14159 * dots.radius * dots.radius;
    var dot = mix(sharp, even, smoothstep(0.3, 0.7, pixel));
    dot *= mix(step(random(cell), dots.lit), dots.lit, smoothstep(0.5, 1.0, pixel));
    return dot;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr = pbr_input_from_standard_material(in, is_front);
    if dots.radius > 0.0 {
        let part = coverage(in.world_position.xyz, in.world_normal);
        let base = pbr.material.base_color;
        pbr.material.base_color = vec4(mix(base.rgb, dots.color.rgb, part), max(base.a, part));
        pbr.material.emissive += vec4(dots.color.rgb * dots.color.a * part, 0.0);
    }
    let edge = pow(1.0 - saturate(dot(pbr.N, pbr.V)), 2.5);
    pbr.material.emissive += vec4(dots.rim.rgb * dots.rim.a * edge, 0.0);
    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr, apply_pbr_lighting(pbr));
    return out;
}
