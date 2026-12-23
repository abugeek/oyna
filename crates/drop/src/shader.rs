//! The shader that draws a [`DropFrame`](crate::scene::DropFrame), once for
//! every platform.

const MOMENT: &str = include_str!("moment.shader");

/// Metal: `drop_vertex` and `drop_fragment`. Buffer 0 holds the uniforms,
/// texture 0 the screen behind and texture 1 the photo, both with mipmaps.
#[must_use]
pub fn metal() -> String {
    // Metal has no global uniforms; as members of a struct they look the same.
    format!(
        r"#include <metal_stdlib>
using namespace metal;
struct Moment {{
  float4 u[8];
  texture2d<float> backdrop;
  texture2d<float> photo;
  float angleOf(float2 q) {{ return atan2(q.y, q.x); }}
  float4 soften(texture2d<float> picture, float2 uv, float lod, float2 shape) {{
    constexpr sampler smooth(filter::linear, mip_filter::linear, address::clamp_to_edge);
    if (lod < 0.05) {{ return picture.sample(smooth, uv); }}
    float4 sum = float4(0.0);
    float reach = exp2(lod) * 0.0022;
    for (int i = 0; i < 12; i++) {{
      float a = float(i) * 2.4;
      float r = sqrt((float(i) + 0.5) / 12.0) * reach;
      sum += picture.sample(smooth, uv + float2(cos(a), sin(a)) * r * shape, level(max(lod - 0.5, 0.0)));
    }}
    return sum / 12.0;
  }}
  float4 backdropAt(float2 p, float soft) {{
    return soften(backdrop, p / u[0].xy, soft * 4.6, float2(1.0, u[0].x / u[0].y));
  }}
  float3 photoAt(float2 uv, float soft) {{
    return soften(photo, uv, soft * 4.0, float2(1.0, u[3].z / u[3].w)).xyz;
  }}
{MOMENT}
}};
struct Corner {{ float4 position [[position]]; float2 uv; }};
vertex Corner drop_vertex(uint id [[vertex_id]]) {{
  float2 uv = float2(float((id << 1) & 2), float(id & 2));
  return {{ float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv }};
}}
fragment float4 drop_fragment(Corner in [[stage_in]], constant float4 *u [[buffer(0)]],
                              texture2d<float> backdrop [[texture(0)]],
                              texture2d<float> photo [[texture(1)]]) {{
  Moment m;
  for (int i = 0; i < 8; i++) {{ m.u[i] = u[i]; }}
  m.backdrop = backdrop;
  m.photo = photo;
  return m.moment(in.uv * u[0].xy);
}}
"
    )
}

/// Android 13 and later. `density` is pixels in a point. Each picture comes
/// twice, sharp and already blurred, with its size in pixels.
#[must_use]
pub fn agsl() -> String {
    format!(
        r"uniform float4 u[8];
uniform float density;
uniform shader backdrop;
uniform shader backdropSoft;
uniform shader photo;
uniform shader photoSoft;
uniform float2 backdropSize;
uniform float2 backdropSoftSize;
uniform float2 photoSize;
uniform float2 photoSoftSize;
float angleOf(float2 q) {{ return atan(q.y, q.x); }}
float4 backdropAt(float2 p, float soft) {{
  float2 uv = clamp(p / u[0].xy, 0.0, 1.0);
  float4 sharp = float4(backdrop.eval(uv * backdropSize));
  float4 blurred = float4(backdropSoft.eval(uv * backdropSoftSize));
  return mix(sharp, blurred, smoothstep(0.0, 0.7, soft));
}}
float3 photoAt(float2 uv, float soft) {{
  float2 at = clamp(uv, 0.0, 1.0);
  float4 sharp = float4(photo.eval(at * photoSize));
  float4 blurred = float4(photoSoft.eval(at * photoSoftSize));
  return mix(sharp, blurred, smoothstep(0.0, 0.9, soft)).xyz;
}}
{MOMENT}
half4 main(float2 xy) {{ return half4(moment(xy / density)); }}
"
    )
}
