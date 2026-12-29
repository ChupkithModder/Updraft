use crate::util::*;
use std::sync::Mutex;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// One D3D11 device shared by capture and overlay. `lock` serialises the immediate context.
pub struct Gpu {
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub output: Option<IDXGIOutput1>,
    pub w: u32,
    pub h: u32,
    pub lock: Mutex<()>,
}
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

impl Gpu {
    pub fn new() -> Res<Self> {
        unsafe {
            let fac: IDXGIFactory1 = CreateDXGIFactory1()?;
            // Desktop duplication needs the device on the adapter that owns the primary output.
            let mut pick: Option<(IDXGIAdapter1, IDXGIOutput1, RECT)> = None;
            let mut i = 0;
            'find: while let Ok(ad) = fac.EnumAdapters1(i) {
                i += 1;
                let mut j = 0;
                while let Ok(o) = ad.EnumOutputs(j) {
                    j += 1;
                    let d = o.GetDesc()?;
                    let r = d.DesktopCoordinates;
                    let name = |w: &[u16]| String::from_utf16_lossy(w).trim_end_matches('\0').to_string();
                    log(format!("output {} on {} at {},{} {}x{} attached {}", name(&d.DeviceName), name(&ad.GetDesc1()?.Description), r.left, r.top, r.right - r.left, r.bottom - r.top, d.AttachedToDesktop.as_bool()));
                    if r.left == 0 && r.top == 0 {
                        pick = Some((ad.clone(), o.cast()?, r));
                        break 'find;
                    }
                }
            }
            let mut dev = None;
            let mut ctx = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let (ad, ty) = match &pick {
                Some((a, _, _)) => (Some(a.cast::<IDXGIAdapter>()?), D3D_DRIVER_TYPE_UNKNOWN),
                None => (None, D3D_DRIVER_TYPE_HARDWARE),
            };
            D3D11CreateDevice(
                ad.as_ref(), ty, HMODULE::default(), flags, Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION,
                Some(&mut dev), None, Some(&mut ctx),
            )?;
            let dev = dev.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let _ = ctx.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            if let Ok(d) = dev.cast::<IDXGIDevice1>() {
                let _ = d.SetMaximumFrameLatency(1);
                let _ = d.SetGPUThreadPriority(5);
            }
            let (w, h) = match &pick {
                Some((_, _, r)) => ((r.right - r.left) as u32, (r.bottom - r.top) as u32),
                None => {
                    use windows::Win32::UI::WindowsAndMessaging::*;
                    (GetSystemMetrics(SM_CXSCREEN) as u32, GetSystemMetrics(SM_CYSCREEN) as u32)
                }
            };
            Ok(Self { dev, ctx, output: pick.map(|p| p.1), w, h, lock: Mutex::new(()) })
        }
    }

    pub fn texture(&self, w: u32, h: u32, fmt: DXGI_FORMAT, bind: u32, mips: u32, usage: D3D11_USAGE, cpu: u32, misc: u32, data: Option<&[u8]>, pitch: u32) -> Res<ID3D11Texture2D> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w, Height: h, MipLevels: mips, ArraySize: 1, Format: fmt,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, MiscFlags: misc,
        };
        let init = data.map(|b| D3D11_SUBRESOURCE_DATA { pSysMem: b.as_ptr() as _, SysMemPitch: pitch, SysMemSlicePitch: 0 });
        let mut t = None;
        unsafe { self.dev.CreateTexture2D(&d, init.as_ref().map(|p| p as *const _), Some(&mut t))? };
        Ok(t.unwrap())
    }

    pub fn compile(src: &str, entry: &str, target: &str) -> Res<Vec<u8>> {
        unsafe {
            let e = std::ffi::CString::new(entry).unwrap();
            let t = std::ffi::CString::new(target).unwrap();
            let mut blob = None;
            let mut err = None;
            let r = D3DCompile(
                src.as_ptr() as _, src.len(), None, None, None, PCSTR(e.as_ptr() as _), PCSTR(t.as_ptr() as _),
                D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut blob, Some(&mut err),
            );
            if let Err(x) = r {
                if let Some(e) = err {
                    let s = std::slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize());
                    log(format!("shader {entry}: {}", String::from_utf8_lossy(s)));
                }
                return Err(x);
            }
            let b = blob.unwrap();
            Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
        }
    }

    /// Copy a texture region back to the CPU as tightly packed BGRA.
    pub fn read(&self, tex: &ID3D11Texture2D, x: u32, y: u32, w: u32, h: u32) -> Res<Vec<u8>> {
        unsafe {
            let st = self.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, 0, 1, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32, 0, None, 0)?;
            let _g = self.lock.lock().unwrap();
            let bx = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
            self.ctx.CopySubresourceRegion(&st, 0, 0, 0, 0, tex, 0, Some(&bx));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let row = (w * 4) as usize;
            let mut out = vec![0u8; row * h as usize];
            for i in 0..h as usize {
                std::ptr::copy_nonoverlapping((m.pData as *const u8).add(i * m.RowPitch as usize), out.as_mut_ptr().add(i * row), row);
            }
            self.ctx.Unmap(&st, 0);
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shaders_compile() {
        let s = include_str!("overlay.hlsl");
        assert!(super::Gpu::compile(s, "vs", "vs_5_0").is_ok());
        for p in ["ps_hud", "ps_cursor", "ps_note", "ps_loop"] {
            assert!(super::Gpu::compile(s, p, "ps_5_0").is_ok(), "{p}: see updraft.log");
        }
    }
}
