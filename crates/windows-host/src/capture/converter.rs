use super::pipeline::EncoderState;
use crate::error::CaptureError;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_BOX;
use windows::Win32::Graphics::Direct3D11::D3D11_COMPARISON_NEVER;
use windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_CULL_NONE;
use windows::Win32::Graphics::Direct3D11::D3D11_FILL_SOLID;
use windows::Win32::Graphics::Direct3D11::D3D11_FILTER_MIN_MAG_MIP_LINEAR;
use windows::Win32::Graphics::Direct3D11::D3D11_MAP_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_RASTERIZER_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_SAMPLER_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE_ADDRESS_CLAMP;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_STAGING;
use windows::Win32::Graphics::Direct3D11::D3D11_VIEWPORT;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext;
use windows::Win32::Graphics::Direct3D11::ID3D11PixelShader;
use windows::Win32::Graphics::Direct3D11::ID3D11RasterizerState;
use windows::Win32::Graphics::Direct3D11::ID3D11RenderTargetView;
use windows::Win32::Graphics::Direct3D11::ID3D11SamplerState;
use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Direct3D11::ID3D11VertexShader;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::PCSTR;
pub(super) struct Converter {
    pub(super) source: ID3D11Texture2D,
    pub(super) target: ID3D11Texture2D,
    pub(super) encoder_texture: ID3D11Texture2D,
    pub(super) sync_staging: ID3D11Texture2D,
    pub(super) direct_copy: bool,
    pub(super) source_view: ID3D11ShaderResourceView,
    pub(super) target_view: ID3D11RenderTargetView,
    pub(super) vertex: ID3D11VertexShader,
    pub(super) pixel: ID3D11PixelShader,
    pub(super) sampler: ID3D11SamplerState,
    pub(super) rasterizer: ID3D11RasterizerState,
    pub(super) viewport: D3D11_VIEWPORT,
}

/// Keeps a staging texture mapped until the guard drops, so an early `?` from
/// the encoder cannot skip `Unmap` (RUST-12).
pub(super) struct MappedTexture<'a> {
    pub(super) context: &'a ID3D11DeviceContext,
    pub(super) texture: &'a ID3D11Texture2D,
}

impl Drop for MappedTexture<'_> {
    fn drop(&mut self) {
        // SAFETY: the texture was mapped by the matching `Map` call and this
        // guard is the only owner of that mapping. Unmap is called once.
        unsafe {
            self.context.Unmap(self.texture, 0);
        }
    }
}

pub(super) fn copy_texture_to_encoder(
    state: &mut EncoderState,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) {
    // SAFETY: `texture` belongs to the same D3D11 device as the converter's
    // textures; `context` is that device's immediate context.
    unsafe {
        if state.converter.direct_copy {
            context.CopyResource(&state.converter.encoder_texture, texture);
        } else {
            context.CopyResource(&state.converter.source, texture);
            render_converter(&state.converter, context);
        }
        sync_encoder_texture(&state.converter, context);
    }
}

/// Scales the converter's source texture into its encoder texture.
pub(super) fn render_converter(converter: &Converter, context: &ID3D11DeviceContext) {
    // SAFETY: every view, shader and sampler belongs to this converter's
    // device, and `context` is that device's immediate context.
    unsafe {
        context.OMSetRenderTargets(
            Some(std::slice::from_ref(&Some(converter.target_view.clone()))),
            None,
        );
        context.RSSetViewports(Some(std::slice::from_ref(&converter.viewport)));
        context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.RSSetState(Some(&converter.rasterizer));
        context.VSSetShader(&converter.vertex, None);
        context.PSSetShader(&converter.pixel, None);
        context.PSSetShaderResources(
            0,
            Some(std::slice::from_ref(&Some(converter.source_view.clone()))),
        );
        context.PSSetSamplers(
            0,
            Some(std::slice::from_ref(&Some(converter.sampler.clone()))),
        );
        context.Draw(3, 0);
        context.CopyResource(&converter.encoder_texture, &converter.target);
    }
}

/// Submits the GPU work and waits until the encoder texture is readable.
pub(super) fn sync_encoder_texture(converter: &Converter, context: &ID3D11DeviceContext) {
    // SAFETY: the staging texture and encoder texture belong to this
    // converter's device; the 1x1 copy box is inside the encoder texture.
    unsafe {
        // Flush so the GPU copy is submitted before the duplication frame is
        // recycled; without this the encoder can read a black frame.
        context.Flush();
        // Flush only submits the copy. Wait for it to finish before NVENC reads
        // the registered texture, otherwise keyframes can be captured while the
        // copy is still in flight and the whole GOP is encoded black.
        let sync_box = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: 1,
            bottom: 1,
            back: 1,
        };
        context.CopySubresourceRegion(
            &converter.sync_staging,
            0,
            0,
            0,
            0,
            &converter.encoder_texture,
            0,
            Some(&sync_box),
        );
        let mut sync_mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(
                &converter.sync_staging,
                0,
                D3D11_MAP_READ,
                0,
                Some(&raw mut sync_mapped),
            )
            .is_ok()
        {
            context.Unmap(&converter.sync_staging, 0);
        }
    }
}

pub(super) fn create_converter(
    device: &ID3D11Device,
    source_desc: &D3D11_TEXTURE2D_DESC,
    width: u32,
    height: u32,
    reuse_source: Option<&ID3D11Texture2D>,
) -> Result<Converter, CaptureError> {
    if source_desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT
        && source_desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
    {
        return Err(format!(
            "unsupported desktop capture format {:?}",
            source_desc.Format
        )
        .into());
    }
    let mut source_texture = None;
    let mut source_shader_view = None;
    let mut target_texture = None;
    let mut target_render_view = None;
    let mut vertex_shader = None;
    let mut pixel_shader = None;
    let mut sampler = None;
    let mut rasterizer = None;
    // SAFETY: all textures, shaders and views are created on the live
    // `device`; each out-pointer is valid for its call and checked below.
    unsafe {
        let source_texture = if let Some(reused) = reuse_source {
            reused.clone()
        } else {
            let mut source_create = *source_desc;
            source_create.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            source_create.Usage = D3D11_USAGE_DEFAULT;
            source_create.CPUAccessFlags = 0;
            source_create.MiscFlags = 0;
            device
                .CreateTexture2D(
                    &raw const source_create,
                    None,
                    Some(&raw mut source_texture),
                )
                .map_err(|error| -> CaptureError {
                    format!("create FP16 source: {error}").into()
                })?;
            source_texture.ok_or_else(|| -> CaptureError {
                "D3D11 did not create the conversion source"
                    .to_string()
                    .into()
            })?
        };
        device
            .CreateShaderResourceView(&source_texture, None, Some(&raw mut source_shader_view))
            .map_err(|error| -> CaptureError { format!("create source SRV: {error}").into() })?;
        let source_view = source_shader_view
            .take()
            .ok_or_else(|| -> CaptureError { "D3D11 did not create the source SRV".into() })?;

        let target_create = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        device
            .CreateTexture2D(
                &raw const target_create,
                None,
                Some(&raw mut target_texture),
            )
            .map_err(|error| -> CaptureError { format!("create BGRA8 target: {error}").into() })?;
        let target_texture = target_texture.ok_or_else(|| -> CaptureError {
            "D3D11 did not create the conversion target"
                .to_string()
                .into()
        })?;
        let mut encoder_texture = None;
        let mut encoder_create = target_create;
        encoder_create.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
        device
            .CreateTexture2D(
                &raw const encoder_create,
                None,
                Some(&raw mut encoder_texture),
            )
            .map_err(|error| -> CaptureError {
                format!("create BGRA8 encoder input: {error}").into()
            })?;
        let encoder_texture = encoder_texture.ok_or_else(|| -> CaptureError {
            "D3D11 did not create the encoder input".to_string().into()
        })?;
        device
            .CreateRenderTargetView(&target_texture, None, Some(&raw mut target_render_view))
            .map_err(|error| -> CaptureError { format!("create target RTV: {error}").into() })?;
        let target_view = target_render_view
            .take()
            .ok_or_else(|| -> CaptureError { "D3D11 did not create the target RTV".into() })?;

        let vertex_blob = compile_shader(SHADER_SOURCE, "VSMain", "vs_5_0")?;
        let pixel_blob = compile_shader(SHADER_SOURCE, "PSMain", "ps_5_0")?;
        let vertex_bytes = std::slice::from_raw_parts(
            vertex_blob.GetBufferPointer().cast::<u8>(),
            vertex_blob.GetBufferSize(),
        );
        let pixel_bytes = std::slice::from_raw_parts(
            pixel_blob.GetBufferPointer().cast::<u8>(),
            pixel_blob.GetBufferSize(),
        );
        device
            .CreateVertexShader(vertex_bytes, None, Some(&raw mut vertex_shader))
            .map_err(|error| -> CaptureError { format!("create vertex shader: {error}").into() })?;
        device
            .CreatePixelShader(pixel_bytes, None, Some(&raw mut pixel_shader))
            .map_err(|error| -> CaptureError { format!("create pixel shader: {error}").into() })?;

        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        device
            .CreateSamplerState(&raw const sampler_desc, Some(&raw mut sampler))
            .map_err(|error| -> CaptureError { format!("create sampler: {error}").into() })?;

        let mut sync_staging = None;
        let sync_create = D3D11_TEXTURE2D_DESC {
            Width: 1,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        device
            .CreateTexture2D(&raw const sync_create, None, Some(&raw mut sync_staging))
            .map_err(|error| -> CaptureError {
                format!("create copy sync staging: {error}").into()
            })?;
        let sync_staging = sync_staging.ok_or_else(|| -> CaptureError {
            "D3D11 did not create copy sync staging".to_string().into()
        })?;

        let rasterizer_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: false.into(),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: true.into(),
            ScissorEnable: false.into(),
            MultisampleEnable: false.into(),
            AntialiasedLineEnable: false.into(),
        };
        device
            .CreateRasterizerState(&raw const rasterizer_desc, Some(&raw mut rasterizer))
            .map_err(|error| -> CaptureError { format!("create rasterizer: {error}").into() })?;

        Ok(Converter {
            source: source_texture,
            target: target_texture,
            encoder_texture,
            sync_staging,
            direct_copy: source_desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                && source_desc.Width == width
                && source_desc.Height == height,
            source_view,
            target_view,
            vertex: vertex_shader.ok_or_else(|| -> CaptureError {
                "D3D11 did not create the vertex shader".into()
            })?,
            pixel: pixel_shader.ok_or_else(|| -> CaptureError {
                "D3D11 did not create the pixel shader".into()
            })?,
            sampler: sampler
                .ok_or_else(|| -> CaptureError { "D3D11 did not create the sampler".into() })?,
            rasterizer: rasterizer
                .ok_or_else(|| -> CaptureError { "D3D11 did not create the rasterizer".into() })?,
            viewport: D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            },
        })
    }
}

const SHADER_SOURCE: &str = r"
struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VSOut VSMain(uint id : SV_VertexID) {
    float2 p = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = float2(p.x, 1.0 - p.y);
    return o;
}
Texture2D<float4> Source : register(t0);
SamplerState Sample : register(s0);
float4 PSMain(VSOut i) : SV_Target {
    float4 color = Source.Sample(Sample, i.uv);
    return float4(saturate(color.rgb), 1.0);
}
";

unsafe fn compile_shader(
    source: &str,
    entry: &str,
    target: &str,
) -> Result<ID3DBlob, CaptureError> {
    // SAFETY: `source`, `entry` and `target` are valid Rust strings for the
    // duration of the call; `D3DCompile` only reads them and writes the two
    // out-parameters, which are valid stack locals.
    unsafe {
        let entry = std::ffi::CString::new(entry)?;
        let target = std::ffi::CString::new(target)?;
        let mut blob: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            None,
            None,
            None,
            PCSTR::from_raw(entry.as_ptr().cast()),
            PCSTR::from_raw(target.as_ptr().cast()),
            0,
            0,
            &mut blob,
            Some(&mut errors),
        )
        .map_err(|error| -> CaptureError {
            let message = errors.map_or_else(
                || format!("{error}"),
                |blob| {
                    let bytes = std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    );
                    String::from_utf8_lossy(bytes).to_string()
                },
            );
            message.into()
        })?;
        blob.ok_or_else(|| -> CaptureError { "D3DCompile returned no shader".into() })
    }
}
