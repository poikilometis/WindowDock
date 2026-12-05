use std::{cell::RefCell, io, time::Instant};

use serde_json::{Value, json};
use windowdock_windows::WindowHandle;
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND as CompositionHwnd, POINT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::*,
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface,
                IDCompositionTarget,
            },
            Dxgi::{
                Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIAdapter, IDXGIDevice, IDXGISurface, IDXGISurface2,
            },
        },
    },
    core::Interface,
};
use windows_sys::Win32::{
    Foundation::{HWND, LRESULT},
    UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_APP},
};

pub(crate) const DRAW_COMPOSITION: u32 = WM_APP + 42;
const SIDE: u32 = 32;
const COLORS: [([f32; 4], u32); 3] = [
    ([1.0, 0.0, 0.0, 1.0], 0xffff0000),
    ([0.0, 1.0, 0.0, 1.0], 0xff00ff00),
    ([0.0, 0.0, 1.0, 1.0], 0xff0000ff),
];

thread_local! {
    static FIXTURE: RefCell<Option<(HWND, CompositionSurface)>> = const { RefCell::new(None) };
}

pub(super) fn install(window: HWND) -> io::Result<()> {
    let surface = CompositionSurface::new(window)?;
    FIXTURE.with(|fixture| fixture.replace(Some((window, surface))));
    Ok(())
}

pub(crate) fn draw_composition(window: HWND, frame: usize) -> LRESULT {
    FIXTURE.with(|fixture| {
        let Ok(resources) = fixture.try_borrow_mut() else {
            return 0;
        };
        let Some((_, surface)) = resources.as_ref().filter(|(hwnd, _)| *hwnd == window) else {
            return 0;
        };
        let Some((color, _)) = COLORS.get(frame) else {
            return 0;
        };
        match surface.draw(color) {
            Ok(pixel) => pixel as LRESULT,
            Err(error) => {
                eprintln!("DirectComposition fixture frame {frame}: {error}");
                0
            }
        }
    })
}

pub(crate) fn remove_composition(window: HWND) {
    FIXTURE.with(|fixture| {
        if let Ok(mut resources) = fixture.try_borrow_mut()
            && resources.as_ref().is_some_and(|(hwnd, _)| *hwnd == window)
        {
            resources.take();
        }
    });
}

pub(super) fn verify(window: WindowHandle, frame: usize, stage: &str) -> io::Result<Value> {
    let mut response = 0;
    let started = Instant::now();
    // SAFETY: this sends a frame index and receives one pixel value from the exact test-owned
    // window. No pointers cross the process boundary.
    let delivered = unsafe {
        SendMessageTimeoutW(
            window.0 as HWND,
            DRAW_COMPOSITION,
            frame,
            0,
            SMTO_ABORTIFHUNG,
            5_000,
            &mut response,
        )
    };
    let elapsed = started.elapsed();
    if delivered == 0 {
        return Err(io::Error::other(format!(
            "DirectComposition frame {stage}: {}",
            io::Error::last_os_error()
        )));
    }
    let actual = response as u32;
    let (_, expected) = COLORS[frame];
    if actual != expected {
        return Err(io::Error::other(format!(
            "DirectComposition frame {stage} read {actual:#010x}, expected {expected:#010x}"
        )));
    }
    Ok(json!({
        "stage": stage,
        "pixel_bgra": actual.to_le_bytes(),
        "draw_and_commit_ms": elapsed.as_secs_f64() * 1_000.0,
    }))
}

struct CompositionSurface {
    context: ID3D11DeviceContext,
    composition: IDCompositionDevice,
    _target: IDCompositionTarget,
    surface: IDCompositionSurface,
    color: ID3D11Texture2D,
    view: ID3D11RenderTargetView,
    readback: ID3D11Texture2D,
}

impl CompositionSurface {
    fn new(window: HWND) -> io::Result<Self> {
        let mut device = None;
        let mut context = None;
        // SAFETY: these are independent output slots, and WARP uses no supplied adapter or DLL.
        stage("D3D11CreateDevice (WARP)", unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        })?;
        let device = device.ok_or_else(|| io::Error::other("Missing fixture D3D11 device"))?;
        let context = context.ok_or_else(|| io::Error::other("Missing fixture D3D11 context"))?;
        let dxgi = stage("query IDXGIDevice", device.cast::<IDXGIDevice>())?;
        // SAFETY: the live device creates composition resources for the current thread's own HWND.
        let (composition, target, surface) = unsafe {
            let composition: IDCompositionDevice =
                stage("DCompositionCreateDevice", DCompositionCreateDevice(&dxgi))?;
            let target = stage(
                "CreateTargetForHwnd",
                composition.CreateTargetForHwnd(CompositionHwnd(window), true),
            )?;
            let surface = stage(
                "create DirectComposition surface",
                composition.CreateSurface(
                    SIDE,
                    SIDE,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_IGNORE,
                ),
            )?;
            let visual = stage(
                "create DirectComposition visual",
                composition.CreateVisual(),
            )?;
            stage("attach fixture surface", visual.SetContent(&surface))?;
            stage("attach fixture visual", target.SetRoot(&visual))?;
            (composition, target, surface)
        };

        let description = D3D11_TEXTURE2D_DESC {
            Width: SIDE,
            Height: SIDE,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let color = texture(&device, &description)?;
        let readback = texture(
            &device,
            &D3D11_TEXTURE2D_DESC {
                Width: 1,
                Height: 1,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..description
            },
        )?;
        let mut view = None;
        // SAFETY: the texture belongs to this device and the writable output stores one interface.
        stage("create fixture render target", unsafe {
            device.CreateRenderTargetView(&color, None, Some(&mut view))
        })?;
        let view = view.ok_or_else(|| io::Error::other("Missing fixture render target"))?;
        Ok(Self {
            context,
            composition,
            _target: target,
            surface,
            color,
            view,
            readback,
        })
    }

    fn draw(&self, color: &[f32; 4]) -> io::Result<u32> {
        let mut offset = POINT::default();
        // SAFETY: request the full test surface and provide writable draw-offset storage.
        let update: IDXGISurface = stage("begin fixture surface update", unsafe {
            self.surface.BeginDraw(None, &mut offset)
        })?;
        let pixel = self.paint_and_read(&update, offset, color);
        drop(update);
        // SAFETY: BeginDraw succeeded on this surface and its returned interface has been released.
        let ended = stage("end fixture surface update", unsafe {
            self.surface.EndDraw()
        });
        let pixel = pixel?;
        ended?;
        // SAFETY: commit only this fixture's composition tree and wait for that transaction.
        unsafe {
            stage("commit fixture composition", self.composition.Commit())?;
            stage(
                "wait for fixture composition",
                self.composition.WaitForCommitCompletion(),
            )?;
        }
        Ok(pixel)
    }

    fn paint_and_read(
        &self,
        update: &IDXGISurface,
        offset: POINT,
        color: &[f32; 4],
    ) -> io::Result<u32> {
        // SAFETY: the returned draw surface remains live for the complete update.
        let description = stage("read fixture surface description", unsafe {
            update.GetDesc()
        })?;
        let x = u32::try_from(offset.x).map_err(io::Error::other)?;
        let y = u32::try_from(offset.y).map_err(io::Error::other)?;
        if description.Format != DXGI_FORMAT_B8G8R8A8_UNORM
            || x + SIDE > description.Width
            || y + SIDE > description.Height
        {
            return Err(io::Error::other(
                "DirectComposition returned an unexpected update rectangle",
            ));
        }
        let update = stage(
            "query fixture update surface",
            update.cast::<IDXGISurface2>(),
        )?;
        let mut subresource = 0;
        // SAFETY: the DXGI surface owns the exact texture and subresource for this update.
        let destination: ID3D11Texture2D = stage("query fixture update texture", unsafe {
            update.GetResource(&mut subresource)
        })?;
        let texel = D3D11_BOX {
            left: x + SIDE / 2,
            top: y + SIDE / 2,
            front: 0,
            right: x + SIDE / 2 + 1,
            bottom: y + SIDE / 2 + 1,
            back: 1,
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both copies are inside the checked update rectangle. All textures are on the
        // same D3D11 device; the readback has space for exactly one BGRA pixel.
        unsafe {
            self.context.ClearRenderTargetView(&self.view, color);
            self.context.CopySubresourceRegion(
                &destination,
                subresource,
                x,
                y,
                0,
                &self.color,
                0,
                None,
            );
            self.context.CopySubresourceRegion(
                &self.readback,
                0,
                0,
                0,
                0,
                &destination,
                subresource,
                Some(&texel),
            );
            stage(
                "map fixture pixel for readback",
                self.context
                    .Map(&self.readback, 0, D3D11_MAP_READ, 0, Some(&mut mapped)),
            )?;
            let pixel = mapped.pData.cast::<u32>().read_unaligned();
            self.context.Unmap(&self.readback, 0);
            Ok(u32::from_le(pixel))
        }
    }
}

fn texture(
    device: &ID3D11Device,
    description: &D3D11_TEXTURE2D_DESC,
) -> io::Result<ID3D11Texture2D> {
    let mut result = None;
    // SAFETY: the descriptor lives through the call and the writable output holds one interface.
    stage("create fixture texture", unsafe {
        device.CreateTexture2D(description, None, Some(&mut result))
    })?;
    result.ok_or_else(|| io::Error::other("Missing fixture texture"))
}

fn stage<T>(name: &str, result: windows::core::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::other(format!("{name}: {error}")))
}
