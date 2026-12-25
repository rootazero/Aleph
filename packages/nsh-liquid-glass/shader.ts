// Geometry is in layout points, including at fractional display scales.
// A transparent or absent sample resolves to the solid base, never to black.
export const GLASS_SHADER = `
struct Uniforms {
  version: f32,
  radius: f32,
  dark: f32,
  clear: f32,
  pressed: f32,
  hovered: f32,
}

fn tap(p: vec2f, base: vec3f) -> vec3f {
  let pixel = vec2f(0.5) / max(nsh.size * nsh.scale, vec2f(1.0));
  let c = sample_backdrop(clamp(p, pixel, vec2f(1.0) - pixel));
  return mix(base, c.rgb, c.a);
}

fn shade(uv: vec2f) -> vec4f {
  let halfSize = nsh.size * 0.5;
  let p = uv * nsh.size - halfSize;
  let r = min(uniforms.radius, min(halfSize.x, halfSize.y));
  let q = abs(p) - halfSize + r;
  let corner = max(q, vec2f(0.0));
  let depth = r - length(corner) - min(max(q.x, q.y), 0.0);
  let axis = select(vec2f(0.0, 1.0), vec2f(1.0, 0.0), q.x > q.y);
  let normal = sign(p) * select(axis, corner / max(length(corner), 0.001), length(corner) > 0.001);
  let bevel = min(14.0, min(halfSize.x, halfSize.y) * 0.68);
  let rim = 1.0 - smoothstep(0.0, max(bevel, 0.1), depth);
  let center = uv - normal * (bevel * rim * (0.8 + 0.16 * uniforms.pressed)) / nsh.size;
  let base = mix(vec3f(0.99, 0.995, 1.0), vec3f(0.07, 0.09, 0.14), uniforms.dark);
  let blur = mix(5.0, 2.4, uniforms.clear) * (1.0 - 0.6 * rim) / nsh.size;
  var color = tap(center, base) * 0.2;
  for (var i = 0; i < 12; i++) {
    let a = f32(i) * 2.399963;
    let delta = vec2f(cos(a), sin(a)) * sqrt((f32(i) + 0.5) / 12.0);
    color += tap(center + delta * blur, base) * (0.8 / 12.0);
  }
  let luma = dot(color, vec3f(0.213, 0.715, 0.072));
  let saturated = clamp(mix(vec3f(luma), color, 1.32), vec3f(0.0), vec3f(1.0));
  let tint = mix(0.71, 0.59, uniforms.clear) + 0.08 * uniforms.dark;
  let light = dot(normal, vec2f(-0.48, -0.877));
  let shine = (0.17 + 0.32 * abs(light) + 0.12 * light) * (1.0 - smoothstep(0.0, 1.5, depth));
  let surface = mix(saturated, base, tint - rim * 0.23);
  let accent = mix(vec3f(0.09, 0.36, 0.77), vec3f(0.49, 0.74, 1.0), uniforms.dark);
  let body = mix(surface, accent, 0.12 * uniforms.hovered + 0.1 * uniforms.pressed);
  let rgb = mix(body, vec3f(1.0), shine + 0.06 * rim * max(0.0, light) + 0.035 * uniforms.pressed);
  // On white canvas the highlight alone vanishes. A cool refracted edge
  // under the highlight keeps small controls distinct without a hard ring.
  let line = 1.0 - smoothstep(0.5, 1.75, depth);
  let darken = (0.125 - light * 0.035) * line + (0.045 - light * 0.02) * rim;
  let glass = mix(rgb, vec3f(0.12, 0.21, 0.36), darken * (1.0 - uniforms.dark));
  return vec4f(glass, smoothstep(-0.5, 0.5, depth * nsh.scale));
}
`;
