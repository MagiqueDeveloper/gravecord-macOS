//! Converts decoded 10-bit pictures (`P010`) into 8-bit `NV12` on the graphics card, PQ and HLG tone-mapped to SDR.
//!
//! The same arithmetic as `mf_codec::decode_surface` does on the CPU, which stays the fallback: 8-bit rounding for SDR,
//! and for HDR the BT.2100 transfer functions, BT.2020 to BT.709, the highlight roll-off and BT.601 limited output.
#![allow(unsafe_code)]

use super::d3d11::D3d11Readback;
use super::mf_codec::{HdrSpec, HdrTransfer};
use crate::{Error, Result};
use std::sync::OnceLock;
use windows::{
    Win32::Graphics::{
        Direct3D::{
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D, Fxc::D3DCompile,
            ID3DBlob,
        },
        Direct3D11::*,
        Dxgi::Common::*,
    },
    core::PCSTR,
};

const SHADER: &[u8] = b"
cbuffer Params : register(b0) {
    uint2 origin;
    uint transfer;
    uint flags;
};
Texture2D<uint> luma : register(t0);
Texture2D<uint2> chroma : register(t1);

static const float SDR_WHITE = 203.0;

float4 VSMain(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float3 to_linear(float3 e) {
    e = saturate(e);
    if (transfer == 1) {
        float3 p = pow(max(e, 1e-9), 32.0 / 2523.0);
        float3 n = max(p - 3424.0 / 4096.0, 0.0) / max(2413.0 / 128.0 - 2392.0 / 128.0 * p, 1e-9);
        return pow(max(n, 1e-20), 16384.0 / 2610.0) * (10000.0 / SDR_WHITE);
    }
    float3 low = e * e / 3.0;
    float3 high = (exp((e - 0.55991073) / 0.17883277) + 0.28466892) / 12.0;
    return e <= 0.5 ? low : high;
}

float3 tonemap(uint2 at) {
    bool full = (flags & 1) != 0;
    float y = float(luma.Load(int3(at, 0)) >> 6);
    float2 c = float2(chroma.Load(int3(at / 2, 0)) >> 6) - 512.0;
    y = full ? y / 1023.0 : saturate((y - 64.0) / 876.0);
    c = full ? c / 1023.0 : clamp(c / 896.0, -0.5, 0.5);
    float3 rgb = (flags & 2) != 0
        ? float3(y + 1.4746 * c.y, y - 0.16455313 * c.x - 0.57135313 * c.y, y + 1.8814 * c.x)
        : float3(y + 1.5748 * c.y, y - 0.18732427 * c.x - 0.46812427 * c.y, y + 1.8556 * c.x);
    rgb = to_linear(rgb);
    if (transfer == 2) {
        float ys = dot(rgb, float3(0.2627, 0.6780, 0.0593));
        rgb *= ys > 0.0 ? pow(max(ys, 1e-20), 0.2) * (1000.0 / SDR_WHITE) : 0.0;
    }
    if ((flags & 4) != 0) {
        rgb = max(float3(
            dot(rgb, float3(1.660491, -0.5876411, -0.0728499)),
            dot(rgb, float3(-0.1245505, 1.1328999, -0.0083494)),
            dot(rgb, float3(-0.0181508, -0.1005789, 1.1187297))), 0.0);
    }
    const float KNEE = 0.85;
    float peak = max(rgb.r, max(rgb.g, rgb.b));
    if (peak > KNEE) {
        float excess = peak - KNEE;
        float head = 1.0 - KNEE;
        rgb *= (KNEE + head * (excess / (head + excess))) / peak;
    }
    rgb = saturate(rgb);
    return rgb <= 0.018053968510807
        ? rgb * 4.5
        : 1.09929682680944 * pow(max(rgb, 1e-9), 0.45) - 0.09929682680944;
}

float PSLuma(float4 pos : SV_Position) : SV_Target {
    uint2 at = origin + uint2(pos.xy);
    if (transfer == 0) {
        return float(min((luma.Load(int3(at, 0)) + 128) >> 8, 255)) / 255.0;
    }
    float y = 16.0 + 219.0 * dot(tonemap(at), float3(0.299, 0.587, 0.114));
    return clamp(y, 16.0, 235.0) / 255.0;
}

float2 PSChroma(float4 pos : SV_Position) : SV_Target {
    uint2 at = origin + uint2(pos.xy) * 2;
    if (transfer == 0) {
        return float2(min((chroma.Load(int3(at / 2, 0)) + 128) >> 8, 255)) / 255.0;
    }
    float3 rgb = (tonemap(at) + tonemap(at + uint2(1, 0)) + tonemap(at + uint2(0, 1))
        + tonemap(at + uint2(1, 1))) / 4.0;
    float2 c = float2(
        dot(rgb, float3(-0.1687359, -0.3312641, 0.5)),
        dot(rgb, float3(0.5, -0.4186876, -0.0813124)));
    return clamp(128.0 + 224.0 * c, 16.0, 240.0) / 255.0;
}
";

/// The compiled vertex, luma and chroma shaders. Compiling takes tens of milliseconds, so it happens once.
fn shaders() -> Result<&'static [Vec<u8>; 3]> {
    static COMPILED: OnceLock<Option<[Vec<u8>; 3]>> = OnceLock::new();
    COMPILED
        .get_or_init(|| {
            let compile = |entry: &[u8], target: &[u8]| {
                compile(entry, target)
                    .inspect_err(|error| tracing::debug!("P010 shader: {error}"))
                    .ok()
            };
            Some([
                compile(b"VSMain\0", b"vs_5_0\0")?,
                compile(b"PSLuma\0", b"ps_5_0\0")?,
                compile(b"PSChroma\0", b"ps_5_0\0")?,
            ])
        })
        .as_ref()
        .ok_or_else(|| Error::unavailable("the P010 shader did not compile"))
}

fn compile(entry: &[u8], target: &[u8]) -> windows::core::Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: `SHADER` is ASCII with its length given; `entry` and `target` are NUL-terminated; the blob is copied
    // while it is alive.
    unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr()),
            PCSTR(target.as_ptr()),
            0,
            0,
            &mut code,
            None,
        )?;
        let code = code.ok_or_else(windows::core::Error::empty)?;
        Ok(
            std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize())
                .to_vec(),
        )
    }
}

/// The constant buffer of the shader.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Params {
    origin: [u32; 2],
    transfer: u32,
    flags: u32,
}

impl Params {
    fn new(origin: (u32, u32), hdr: Option<HdrSpec>) -> Self {
        Self {
            origin: [origin.0, origin.1],
            transfer: match hdr.map(|spec| spec.transfer) {
                None => 0,
                Some(HdrTransfer::Pq) => 1,
                Some(HdrTransfer::Hlg) => 2,
            },
            flags: hdr.map_or(0, |spec| {
                u32::from(spec.full_range)
                    | u32::from(spec.bt2020_matrix) << 1
                    | u32::from(spec.bt2020_primaries) << 2
            }),
        }
    }
}

/// The textures of one picture size.
struct Targets {
    /// Coded size of the source and cropped size of the result.
    size: ((u32, u32), (u32, u32)),
    /// A copy of the decoded surface: decoder surfaces are not readable by shaders on every card.
    source: ID3D11Texture2D,
    views: [Option<ID3D11ShaderResourceView>; 2],
    output: ID3D11Texture2D,
    luma: ID3D11RenderTargetView,
    chroma: ID3D11RenderTargetView,
}

pub(super) struct P010Converter {
    vertex: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    rasterizer: ID3D11RasterizerState,
    params: ID3D11Buffer,
    targets: Option<Targets>,
}

fn unavailable(what: &'static str) -> impl Fn(windows::core::Error) -> Error {
    move |error| Error::unavailable(format!("P010 {what}: {error}"))
}

fn missing() -> Error {
    Error::unavailable("P010 conversion object was null")
}

impl P010Converter {
    pub(super) fn new(device: &ID3D11Device) -> Result<Self> {
        let [vertex_code, luma_code, chroma_code] = shaders()?;
        let (mut vertex, mut luma, mut chroma) = (None, None, None);
        let (mut rasterizer, mut params) = (None, None);
        // SAFETY: the byte code comes from `D3DCompile`; descriptions and out-pointers are stack locals.
        unsafe {
            device
                .CreateVertexShader(vertex_code, None, Some(&mut vertex))
                .and_then(|()| device.CreatePixelShader(luma_code, None, Some(&mut luma)))
                .and_then(|()| device.CreatePixelShader(chroma_code, None, Some(&mut chroma)))
                .map_err(unavailable("shader"))?;
            let state = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            device
                .CreateRasterizerState(&state, Some(&mut rasterizer))
                .map_err(unavailable("rasterizer"))?;
            let buffer = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device
                .CreateBuffer(&buffer, None, Some(&mut params))
                .map_err(unavailable("constants"))?;
        }
        Ok(Self {
            vertex: vertex.ok_or_else(missing)?,
            luma: luma.ok_or_else(missing)?,
            chroma: chroma.ok_or_else(missing)?,
            rasterizer: rasterizer.ok_or_else(missing)?,
            params: params.ok_or_else(missing)?,
            targets: None,
        })
    }

    /// Converts the part `crop` (x, y, width, height; all even) of one subresource of the `P010` texture `source`. The
    /// result is an `NV12` texture of the size of `crop`, valid until the next call.
    pub(super) fn convert(
        &mut self,
        readback: &D3d11Readback,
        source: &ID3D11Texture2D,
        subresource: u32,
        crop: (u32, u32, u32, u32),
        hdr: Option<HdrSpec>,
    ) -> Result<&ID3D11Texture2D> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `source` is a live texture of the device of `readback`.
        unsafe { source.GetDesc(&mut desc) };
        let (x, y, width, height) = crop;
        let inside = |start: u32, size: u32, whole: u32| {
            size > 0
                && start.is_multiple_of(2)
                && size.is_multiple_of(2)
                && start.checked_add(size).is_some_and(|end| end <= whole)
        };
        if desc.Format != DXGI_FORMAT_P010
            || !inside(x, width, desc.Width)
            || !inside(y, height, desc.Height)
        {
            return Err(Error::failed("P010 picture does not match its format"));
        }
        let size = ((desc.Width, desc.Height), (width, height));
        let targets = match self.targets.take() {
            Some(targets) if targets.size == size => targets,
            _ => Targets::new(readback.device(), size)?,
        };
        let targets = self.targets.insert(targets);
        let params = Params::new((x, y), hdr);
        let viewport = |width: u32, height: u32| D3D11_VIEWPORT {
            Width: width as f32,
            Height: height as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        readback.with_context(|context| {
            // SAFETY: every object belongs to this device and outlives the calls; the context is locked for the
            // whole sequence, and the bindings are cleared at its end.
            unsafe {
                context.CopySubresourceRegion(
                    &targets.source,
                    0,
                    0,
                    0,
                    0,
                    source,
                    subresource,
                    None,
                );
                context.UpdateSubresource(&self.params, 0, None, (&raw const params).cast(), 0, 0);
                context.RSSetState(&self.rasterizer);
                context.IASetInputLayout(None);
                context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                context.VSSetShader(&self.vertex, None);
                context.PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
                context.PSSetShaderResources(0, Some(&targets.views));
                for (target, shader, view) in [
                    (&targets.luma, &self.luma, viewport(width, height)),
                    (
                        &targets.chroma,
                        &self.chroma,
                        viewport(width / 2, height / 2),
                    ),
                ] {
                    context.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
                    context.RSSetViewports(Some(&[view]));
                    context.PSSetShader(shader, None);
                    context.Draw(3, 0);
                }
                context.PSSetShaderResources(0, Some(&[None, None]));
                context.OMSetRenderTargets(Some(&[None]), None);
            }
        });
        Ok(&targets.output)
    }
}

impl Targets {
    fn new(device: &ID3D11Device, size: ((u32, u32), (u32, u32))) -> Result<Self> {
        let texture = |(width, height), format, bind: i32| -> Result<ID3D11Texture2D> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            // SAFETY: a plain texture described by a stack local.
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
                .map_err(unavailable("texture"))?;
            texture.ok_or_else(missing)
        };
        let source = texture(size.0, DXGI_FORMAT_P010, D3D11_BIND_SHADER_RESOURCE.0)?;
        let output = texture(size.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0)?;
        let read = |format| -> Result<ID3D11ShaderResourceView> {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut view = None;
            // SAFETY: a view of one plane of `source`, chosen by its format.
            unsafe { device.CreateShaderResourceView(&source, Some(&desc), Some(&mut view)) }
                .map_err(unavailable("source view"))?;
            view.ok_or_else(missing)
        };
        let write = |format| -> Result<ID3D11RenderTargetView> {
            let desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                },
            };
            let mut view = None;
            // SAFETY: a view of one plane of `output`, chosen by its format.
            unsafe { device.CreateRenderTargetView(&output, Some(&desc), Some(&mut view)) }
                .map_err(unavailable("target view"))?;
            view.ok_or_else(missing)
        };
        Ok(Self {
            size,
            views: [
                Some(read(DXGI_FORMAT_R16_UINT)?),
                Some(read(DXGI_FORMAT_R16G16_UINT)?),
            ],
            luma: write(DXGI_FORMAT_R8_UNORM)?,
            chroma: write(DXGI_FORMAT_R8G8_UNORM)?,
            source,
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::mf_codec::{OutputFormat, PixelKind, decode_surface};
    use super::*;
    use crate::mfrt::Runtime;

    /// Every luma level against a spread of chroma levels, laid out as a `P010` surface.
    fn test_surface(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut push = |value: u32| bytes.extend_from_slice(&((value as u16) << 6).to_le_bytes());
        for row in 0..height {
            for column in 0..width {
                push((column * 1023 / (width - 1) + row * 7) % 1024);
            }
        }
        for row in 0..height / 2 {
            for column in 0..width / 2 {
                push(320 + (column * 5 + row * 11) % 384);
                push(320 + (column * 3 + row * 17) % 384);
            }
        }
        bytes
    }

    #[test]
    fn the_shader_agrees_with_the_cpu_conversion() {
        let Ok(_runtime) = Runtime::open() else {
            eprintln!("Media Foundation is unavailable; nothing to compare");
            return;
        };
        let Ok(mut readback) = D3d11Readback::open_for_adapter(None) else {
            eprintln!("no D3D11 video device; nothing to compare");
            return;
        };
        let (width, height) = (512, 64);
        let bytes = test_surface(width, height);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_P010,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: bytes.as_ptr().cast(),
            SysMemPitch: width * 2,
            SysMemSlicePitch: 0,
        };
        let mut source = None;
        // SAFETY: `bytes` holds the whole surface at the given pitch.
        let created = unsafe {
            readback
                .device()
                .CreateTexture2D(&desc, Some(&data), Some(&mut source))
        };
        let (Ok(()), Some(source)) = (created, source) else {
            eprintln!("no P010 textures on this card; nothing to compare");
            return;
        };
        let mut converter = P010Converter::new(readback.device()).expect("converter");
        let spec = |transfer, wide, full_range| {
            Some(HdrSpec {
                transfer,
                bt2020_matrix: wide,
                bt2020_primaries: wide,
                full_range,
            })
        };
        let crop = (4, 2, width - 8, height - 6);
        for hdr in [
            None,
            spec(HdrTransfer::Pq, true, false),
            spec(HdrTransfer::Pq, true, true),
            spec(HdrTransfer::Hlg, true, false),
            spec(HdrTransfer::Hlg, false, false),
        ] {
            let format = OutputFormat {
                width,
                height,
                stride: width * 2,
                crop,
                kind: PixelKind::P010,
                hdr,
            };
            let expected = decode_surface(&bytes, format).unwrap();
            let output = converter
                .convert(&readback, &source, 0, crop, hdr)
                .expect("convert")
                .clone();
            let actual = readback
                .read_device_texture(&output, 0, usize::MAX, |bytes, width, height, stride| {
                    decode_surface(
                        bytes,
                        OutputFormat {
                            width,
                            height,
                            stride,
                            crop: (0, 0, width, height),
                            kind: PixelKind::Nv12,
                            hdr: None,
                        },
                    )
                })
                .unwrap();
            let (expected, actual) = (expected.cpu_bytes().unwrap(), actual.cpu_bytes().unwrap());
            assert_eq!(expected.len(), actual.len());
            let worst = expected
                .iter()
                .zip(actual.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            // The CPU looks its curves up in tables of 4096 steps.
            let allowed = if hdr.is_some() { 3 } else { 0 };
            assert!(worst <= Some(allowed), "{hdr:?}: {worst:?} levels apart");
        }
    }
}
