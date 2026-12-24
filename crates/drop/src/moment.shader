// The light of a Drop, in the part of the shader languages that Metal,
// Android's AGSL and Direct3D's HLSL share: a vector is written with all its
// numbers. `shader.rs` wraps it for each. A platform supplies:
//
//   u[8]                        DropScene::uniforms
//   float4 backdropAt(p, soft)  the screen behind, premultiplied; clear if none
//   float3 photoAt(uv, soft)    the photo; soft goes from 0 to 1
//   float angleOf(q)            the angle of a vector
//
// Everything is premultiplied, so a computer can lay it over the desktop.

float3 firuza() { return float3(0.333, 0.776, 0.745); }
float3 lapis() { return float3(0.17, 0.38, 0.86); }
float3 ivory() { return float3(0.98, 0.95, 0.88); }
float3 night() { return float3(0.047, 0.078, 0.114); }

float roundBox(float2 p, float2 b, float r) {
  float2 q = abs(p) - b + r;
  return min(max(q.x, q.y), 0.0) + length(max(q, float2(0.0, 0.0))) - r;
}

float3 sheen(float2 q) {
  float half_unit = u[0].z * 0.5;
  return mix(firuza(), lapis(), 0.5 + 0.5 * sin(q.x / half_unit * 2.4 + q.y / half_unit * 1.5 + u[7].x * 0.8));
}

// Samarkand eight-pointed star tiling, drawn as thin lines.
float girih(float2 p) {
  float2 g = abs(p + 19.0 - 38.0 * floor((p + 19.0) / 38.0) - 19.0);
  float s = min(max(g.x, g.y), (g.x + g.y) * 0.7071);
  return exp(-abs(s - 12.0) * 1.1) + 0.5 * exp(-abs(max(g.x, g.y) - 18.5) * 1.4);
}

float4 cover(float4 below, float3 above, float amount) {
  return float4(mix(below.xyz, above, amount), mix(below.w, 1.0, amount));
}

float4 glow(float4 below, float3 light) {
  float most = clamp(max(light.x, max(light.y, light.z)), 0.0, 1.0);
  return float4(below.xyz + light, 1.0 - (1.0 - below.w) * (1.0 - most));
}

float4 shade(float4 below, float amount) {
  return float4(below.xyz * (1.0 - amount), 1.0 - (1.0 - below.w) * (1.0 - amount));
}

// How far a wave pushes the picture (xy) and how bright it is there (z).
float3 waveAt(float2 q, float age, float strength) {
  float r = length(q);
  float w = r - age * 560.0;
  float e = exp(-w * w / 2600.0) * strength * exp(-age * 1.5);
  return float3(q / (r + 1.0) * sin(w * 0.055) * e * 22.0, e);
}

// `box` is centre and half size, `pose` tilt, stretch and alpha.
float4 photoOver(float4 below, float2 p, float4 box, float3 pose, float squeeze, float soft) {
  if (pose.z < 0.004) { return below; }
  float away = (p.y - u[1].y) / (box.w * 0.55);
  float k = exp(-away * away) * squeeze;
  float2 q = p - box.xy;
  q.x = (p.x - mix(box.x, u[1].x, k)) / (1.0 - 0.5 * k);
  q.y = q.y / pose.y;
  q.x = q.x * mix(1.0, pose.y, 0.7);
  float c = cos(pose.x);
  float s = sin(pose.x);
  q = float2(c * q.x + s * q.y, c * q.y - s * q.x);
  float d = roundBox(q, box.zw, min(box.z, box.w) * 0.13);
  float4 col = shade(below, 0.36 * pose.z * exp(-max(roundBox(q - float2(0.0, box.z * 0.06), box.zw, box.z * 0.2), 0.0) / (box.z * 0.2)));
  float inside = smoothstep(0.8, -0.8, d) * pose.z;
  if (inside <= 0.0) { return col; }
  float3 picture = photoAt(q / (box.zw * 2.0) + 0.5, soft);
  picture += sheen(q) * k * 0.45;
  picture += ivory() * 0.35 * smoothstep(2.2, 0.0, abs(d + 1.2)) * (1.0 - smoothstep(-1.0, 1.0, q.y / box.w));
  return cover(col, picture, inside);
}

float4 moment(float2 p) {
  float2 q = p - u[1].xy;
  float r = length(q);
  float unit = u[0].z;
  float light = u[1].w;
  float join = u[2].x;
  float dim = u[2].y;
  float pinch = u[2].z;
  // The prototype's lengths, on a screen of this size.
  float size = unit / 330.0;
  float2 z = q / size;

  float3 wave = waveAt(z, u[6].x, u[6].y) + waveAt(z, u[6].z, u[6].w);
  float pull = exp(-r * r / (0.275 * unit * unit)) * light;
  float2 moved = wave.xy * size + q * pull * 0.3;
  float2 middle = u[0].xy * 0.5;
  float2 at = middle + (p + moved - middle) / (1.0 + 0.06 * dim);
  float4 col = backdropAt(at, dim);
  if (wave.z > 0.02 && dim < 0.2) {
    // The front of a wave splits the colours, like the edge of a lens.
    float split = 0.05 + 0.12 * min(wave.z, 1.0);
    col.x = backdropAt(at - moved * split, dim).x;
    col.z = backdropAt(at + moved * split, dim).z;
  }
  col = float4(col.xyz * (1.0 - 0.74 * dim) + night() * 0.5 * dim, col.w * (1.0 - 0.74 * dim) + 0.74 * dim);

  float angle = angleOf(q);
  float time = u[7].x;
  float wobble = (sin(angle * 3.0 + time * 1.7) + sin(angle * 5.0 - time * 1.1) * 0.6) * (1.2 + 3.0 * (1.0 - join)) * light;
  float x = r / size - u[1].z / size + wobble;
  float3 tint = sheen(q);
  float3 rim = mix(tint, ivory(), 0.75);
  col = glow(col, tint * light * (0.5 * exp(-max(x, 0.0) / 56.0) + 0.2 * exp(-max(x, 0.0) / 180.0)));
  col = glow(col, rim * light * (1.1 * exp(-abs(x) / 2.6) + 0.45 * exp(-abs(x) / 9.0)));
  col = cover(col, night() * 0.6 + tint * 0.22, smoothstep(2.0, -10.0, x) * clamp(join, 0.0, 1.0) * 0.55);

  // A wave lights the tiles as it passes.
  float tiles = girih(z);
  col = glow(col, tint * wave.z * (0.1 + 0.95 * tiles) + ivory() * wave.z * tiles * 0.35);
  col = glow(col, tint * tiles * 0.1 * light * exp(-r / (unit * 0.45)));

  col = photoOver(col, p, u[5], float3(0.0, 1.0, u[4].w), 0.0, 0.0);
  col = photoOver(col, p, u[3], u[4].xyz, pinch, u[2].w);
  // The front of the ring passes over the photo as well.
  col = glow(col, mix(tint, ivory(), 0.5) * light * pinch * 0.5 * exp(-abs(x) / 3.0));

  float grain = fract(sin(dot(p + fract(time), float2(12.98, 78.23))) * 43758.5) - 0.5;
  col = float4(clamp(col.xyz + grain * 0.012 * col.w, float3(0.0, 0.0, 0.0), float3(1.0, 1.0, 1.0)), clamp(col.w, 0.0, 1.0));
  return float4(min(col.xyz, col.www), col.w);
}
