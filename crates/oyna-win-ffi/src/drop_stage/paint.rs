//! Draws a Drop with Direct3D 11 into a swap chain for a `SwapChainPanel`.

use std::ffi::{CString, c_void};
use std::sync::OnceLock;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX, D3D11_RESOURCE_MISC_GENERATE_MIPS,
    D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, D3D11CreateDevice, ID3D11Buffer, ID3D11Device,
    ID3D11DeviceContext, ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MATRIX_3X2_F, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::core::{Interface, PCSTR};

use super::{GRID_SIDE, Photo, Size};

const UNIFORM_BYTES: u32 = 32 * 4;

pub(super) struct Shaders {
    vertex: Vec<u8>,
    pixel: Vec<u8>,
}

/// Compiled once; it takes too long for the moment itself.
pub(super) fn shaders() -> Result<&'static Shaders, String> {
    static COMPILED: OnceLock<Result<Shaders, String>> = OnceLock::new();
    COMPILED
        .get_or_init(|| {
            let source = oyna_drop::shader::hlsl();
            Ok(Shaders {
                vertex: compile(&source, "drop_vertex", "vs_4_0")?,
                pixel: compile(&source, "drop_fragment", "ps_4_0")?,
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn compile(source: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
    let word = |text: &str| CString::new(text).map_err(|error| error.to_string());
    let (name, target) = (word(entry)?, word(target)?);
    let (mut code, mut errors) = (None, None);
    // SAFETY: the strings outlive the call and both results are valid places.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            None,
            None,
            None,
            PCSTR::from_raw(name.as_ptr().cast()),
            PCSTR::from_raw(target.as_ptr().cast()),
            0,
            0,
            &raw mut code,
            Some(&raw mut errors),
        )
    };
    if let Err(error) = compiled {
        let why = errors.map_or_else(
            || error.to_string(),
            |errors| String::from_utf8_lossy(&bytes_of(&errors)).into_owned(),
        );
        return Err(format!("{entry}: {why}"));
    }
    code.map(|code: ID3DBlob| bytes_of(&code))
        .ok_or_else(|| format!("{entry}: nothing was compiled"))
}

fn bytes_of(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: the blob owns that many bytes there for as long as it lives.
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
    .to_vec()
}

pub(super) struct Painter {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    uniforms: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    /// Nothing: this window has its own dark ground behind it.
    clear: ID3D11ShaderResourceView,
    photo: ID3D11ShaderResourceView,
    size: Size,
}

impl Painter {
    pub(super) fn new(size: Size) -> Result<Self, String> {
        Self::open(size, false)
    }

    /// `software` draws without a graphics card.
    fn open(size: Size, software: bool) -> Result<Self, String> {
        let shaders = shaders()?;
        Self::build(size, shaders, software).map_err(|error| format!("Direct3D: {error}"))
    }

    fn build(size: Size, shaders: &Shaders, software: bool) -> windows::core::Result<Self> {
        let (device, context) = if software {
            create_device(D3D_DRIVER_TYPE_WARP)?
        } else {
            create_device(D3D_DRIVER_TYPE_HARDWARE)
                .or_else(|_| create_device(D3D_DRIVER_TYPE_WARP))?
        };
        let swap_chain = create_swap_chain(&device, size)?;
        let (mut vertex, mut pixel, mut uniforms, mut sampler) = (None, None, None, None);
        let constants = D3D11_BUFFER_DESC {
            ByteWidth: UNIFORM_BYTES,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: flag(D3D11_BIND_CONSTANT_BUFFER.0),
            ..Default::default()
        };
        let smooth = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            MaxLOD: D3D11_FLOAT32_MAX,
            ..Default::default()
        };
        // SAFETY: every description and result is valid for its call.
        unsafe {
            device.CreateVertexShader(&shaders.vertex, None, Some(&raw mut vertex))?;
            device.CreatePixelShader(&shaders.pixel, None, Some(&raw mut pixel))?;
            device.CreateBuffer(&raw const constants, None, Some(&raw mut uniforms))?;
            device.CreateSamplerState(&raw const smooth, Some(&raw mut sampler))?;
        }
        let nothing = Photo {
            bgra: vec![0; 4],
            width: 1,
            height: 1,
        };
        let clear = texture(&device, &context, &nothing)?;
        Ok(Self {
            vertex: made(vertex)?,
            pixel: made(pixel)?,
            uniforms: made(uniforms)?,
            sampler: made(sampler)?,
            photo: clear.clone(),
            clear,
            device,
            context,
            swap_chain,
            size,
        })
    }

    pub(super) fn swap_chain(&self) -> *mut c_void {
        self.swap_chain.as_raw()
    }

    pub(super) fn resize(&mut self, size: Size) -> Result<(), String> {
        self.size = size;
        // SAFETY: nothing holds a buffer of the swap chain between two frames.
        unsafe {
            self.context.ClearState();
            self.swap_chain.ResizeBuffers(
                0,
                size.width,
                size.height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            )
        }
        .and_then(|()| fit(&self.swap_chain, size.scale))
        .map_err(|error| format!("Direct3D: {error}"))
    }

    pub(super) fn photo(&mut self, photo: &Photo) -> Result<(), String> {
        self.photo = texture(&self.device, &self.context, photo)
            .map_err(|error| format!("Direct3D: {error}"))?;
        Ok(())
    }

    pub(super) fn draw(&mut self, uniforms: &[f32; 32]) -> Result<(), String> {
        self.render(uniforms)
            // SAFETY: the swap chain is live while `self` is.
            .and_then(|()| unsafe { self.swap_chain.Present(1, DXGI_PRESENT(0)) }.ok())
            .map_err(|error| format!("Direct3D: {error}"))
    }

    #[allow(clippy::cast_precision_loss)] // At most 8192.
    fn render(&self, uniforms: &[f32; 32]) -> windows::core::Result<()> {
        let context = &self.context;
        let room = D3D11_VIEWPORT {
            Width: self.size.width as f32,
            Height: self.size.height as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        // SAFETY: every object belongs to this device, and the numbers are as
        // long as their buffer.
        unsafe {
            let buffer: ID3D11Texture2D = self.swap_chain.GetBuffer(0)?;
            let mut target: Option<ID3D11RenderTargetView> = None;
            self.device
                .CreateRenderTargetView(&buffer, None, Some(&raw mut target))?;
            context.UpdateSubresource(&self.uniforms, 0, None, uniforms.as_ptr().cast(), 0, 0);
            context.OMSetRenderTargets(Some(&[target]), None);
            context.RSSetViewports(Some(&[room]));
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.uniforms.clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.PSSetShaderResources(
                0,
                Some(&[Some(self.clear.clone()), Some(self.photo.clone())]),
            );
            context.Draw(3, 0);
            context.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

/// The flags are small positive numbers in a signed type.
fn flag(flag: i32) -> u32 {
    flag.cast_unsigned()
}

fn made<T>(result: Option<T>) -> windows::core::Result<T> {
    result.ok_or_else(windows::core::Error::empty)
}

fn create_device(
    driver: windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE,
) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    // SAFETY: both results are valid places for the new objects.
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            Some(&raw mut context),
        )?;
    }
    Ok((made(device)?, made(context)?))
}

fn create_swap_chain(device: &ID3D11Device, size: Size) -> windows::core::Result<IDXGISwapChain1> {
    let description = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.width,
        Height: size.height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };
    // SAFETY: the description is valid for the call.
    let swap_chain = unsafe {
        let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
        factory.CreateSwapChainForComposition(device, &raw const description, None)?
    };
    fit(&swap_chain, size.scale)?;
    Ok(swap_chain)
}

/// A panel shows one pixel of its swap chain as one point; this shows it as one
/// pixel.
fn fit(swap_chain: &IDXGISwapChain1, scale: f32) -> windows::core::Result<()> {
    let smaller = DXGI_MATRIX_3X2_F {
        _11: 1.0 / scale,
        _22: 1.0 / scale,
        ..Default::default()
    };
    // SAFETY: the matrix is read during the call only.
    unsafe {
        swap_chain
            .cast::<IDXGISwapChain2>()?
            .SetMatrixTransform(&raw const smaller)
    }
}

fn texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    photo: &Photo,
) -> windows::core::Result<ID3D11ShaderResourceView> {
    // Smaller copies of itself make it soft while it arrives.
    let whole = photo.width > GRID_SIDE;
    let bind = if whole {
        D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0
    } else {
        D3D11_BIND_SHADER_RESOURCE.0
    };
    let description = D3D11_TEXTURE2D_DESC {
        Width: photo.width,
        Height: photo.height,
        MipLevels: u32::from(!whole),
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: flag(bind),
        MiscFlags: if whole {
            flag(D3D11_RESOURCE_MISC_GENERATE_MIPS.0)
        } else {
            0
        },
        ..Default::default()
    };
    let (mut picture, mut view) = (None, None);
    // SAFETY: `bgra` has `width * height * 4` bytes, checked where it came in,
    // and every description and result is valid for its call.
    unsafe {
        device.CreateTexture2D(&raw const description, None, Some(&raw mut picture))?;
        let picture = made(picture)?;
        context.UpdateSubresource(
            &picture,
            0,
            None,
            photo.bgra.as_ptr().cast(),
            photo.width * 4,
            0,
        );
        device.CreateShaderResourceView(&picture, None, Some(&raw mut view))?;
        let view = made(view)?;
        if whole {
            context.GenerateMips(&view);
        }
        Ok(view)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::undocumented_unsafe_blocks)]
mod tests {
    use oyna_drop::scene::{DropScene, DropSide};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
    };

    use super::*;

    impl Painter {
        /// What the next `Present` would show: blue, green, red, alpha.
        fn pixels(&self) -> Vec<[u8; 4]> {
            let (width, height) = (self.size.width as usize, self.size.height as usize);
            unsafe {
                let buffer: ID3D11Texture2D = self.swap_chain.GetBuffer(0).unwrap();
                let mut description = D3D11_TEXTURE2D_DESC::default();
                buffer.GetDesc(&raw mut description);
                description.Usage = D3D11_USAGE_STAGING;
                description.BindFlags = 0;
                description.MiscFlags = 0;
                description.CPUAccessFlags = flag(D3D11_CPU_ACCESS_READ.0);
                let mut copy = None;
                self.device
                    .CreateTexture2D(&raw const description, None, Some(&raw mut copy))
                    .unwrap();
                let copy = copy.unwrap();
                self.context.CopyResource(&copy, &buffer);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
                    .unwrap();
                let mut pixels = Vec::with_capacity(width * height);
                for row in 0..height {
                    let start = mapped
                        .pData
                        .cast::<u8>()
                        .add(row * mapped.RowPitch as usize);
                    pixels.extend_from_slice(std::slice::from_raw_parts(
                        start.cast::<[u8; 4]>(),
                        width,
                    ));
                }
                self.context.Unmap(&copy, 0);
                pixels
            }
        }
    }

    /// Without a graphics card, so it is the same on every machine.
    #[test]
    fn the_ring_and_the_photo_are_drawn_where_the_scene_puts_them() {
        let size = Size::new(400.0, 640.0, 1.0);
        let mut painter = Painter::open(size, true).unwrap();
        let red = Photo {
            bgra: [0, 0, 255, 255].repeat(64 * 80),
            width: 64,
            height: 80,
        };
        painter.photo(&red).unwrap();
        let mut scene = DropScene::new(DropSide::Sender, 400.0, 640.0, 330.0, false);
        scene.set_aspect(0.8);
        scene.set_near(true);
        let mut frame = scene.frame(0.0);
        for _ in 0..180 {
            frame = scene.frame(1.0 / 60.0);
        }
        painter.render(&scene.uniforms(&frame)).unwrap();
        let pixels = painter.pixels();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let at = |x: f32, y: f32| pixels[y as usize * 400 + x as usize];

        let [blue, green, red, alpha] = at(frame.card.x, frame.card.y);
        assert!(
            red > 200 && blue < 60 && green < 60 && alpha > 250,
            "{:?}",
            at(frame.card.x, frame.card.y)
        );
        let rim = at(frame.ring_x + frame.ring_radius, 1.0);
        assert!(
            rim[0] > 100 && rim[1] > 100,
            "no light on the ring: {rim:?}"
        );
        assert!(
            at(4.0, 636.0)[1] < rim[1] / 2,
            "as bright far away from the ring"
        );

        // A new size and the real way out.
        painter.resize(Size::new(300.0, 500.0, 1.5)).unwrap();
        painter.draw(&scene.uniforms(&frame)).unwrap();
        assert_eq!(painter.pixels().len(), 450 * 750);
    }
}
