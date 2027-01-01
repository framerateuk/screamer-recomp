//! Direct3D 11 implementation of the runtime's renderer (`sr_runtime::backend`).
//!
//! The Modern Renderer draws a race's world into a "scene" target whose size is the 4:3 area of the window, so at
//! output resolution; the game's own picture (its HUD over the world; a whole menu) goes over it in clean pixel
//! blocks, then the scene is presented letterboxed.
//!
//! Widescreen: the scene target takes the window's aspect (or an aspect preset's, with black bars where the window
//! differs; `display`) and shows the game's screen space from `-ext` to `640 + ext` horizontally. The game's picture
//! stays 4:3 in the centre, except the parts of its HUD that follow the view's sides (`Part::anchor`).
//!
//! Render scale (other than 100 %): the scene target holds the 3D at that percentage of the picture's size, and a
//! second target (`out`) the picture at full resolution. The game's picture is drawn into both; the 3D marks a
//! coverage target as it draws, and before the next 2D drawing (and the present) it is composed over `out` where it
//! covered, filtered to its size (`ps_resolve`). The HUD and the menus' pictures so stay crisp at any render scale.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sr_runtime::backend::{Backend, Part, Shade};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, PCSTR, s};

#[path = "crt.rs"]
mod crt;
#[cfg(test)]
#[path = "picture_tests.rs"]
mod picture_tests;

const SHADER: &str = include_str!("picture.hlsl");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Nearest-neighbour (sharp texels).
    Nearest,
    Bilinear,
}

/// Settings the overlay changes while the game runs (read every frame).
#[derive(Debug)]
pub struct LiveRender {
    /// 0 nearest, 1 bilinear.
    pub filter: std::sync::atomic::AtomicU8,
    pub vsync: std::sync::atomic::AtomicBool,
    /// `Aspect::index`.
    pub aspect: std::sync::atomic::AtomicU8,
    pub show_fps: std::sync::atomic::AtomicBool,
    /// Percent (`RenderSettings::render_scale`).
    pub render_scale: std::sync::atomic::AtomicU32,
    /// `display::pack_mode` of `RenderSettings::exclusive_mode`.
    pub exclusive_mode: AtomicU64,
}

impl LiveRender {
    pub fn new(s: &RenderSettings) -> Arc<LiveRender> {
        Arc::new(LiveRender {
            filter: std::sync::atomic::AtomicU8::new(match s.filter {
                Filter::Nearest => 0,
                Filter::Bilinear => 1,
            }),
            vsync: std::sync::atomic::AtomicBool::new(s.vsync),
            aspect: std::sync::atomic::AtomicU8::new(s.aspect.index() as u8),
            show_fps: std::sync::atomic::AtomicBool::new(s.show_fps),
            render_scale: std::sync::atomic::AtomicU32::new(s.render_scale),
            exclusive_mode: AtomicU64::new(crate::display::pack_mode(s.exclusive_mode)),
        })
    }
}

#[derive(Clone, Debug)]
pub struct RenderSettings {
    pub filter: Filter,
    pub vsync: bool,
    /// Write every `n`-th presented frame as PNG into this folder (diagnostics).
    pub dump: Option<(std::path::PathBuf, u64)>,
    /// Shape of the picture: the window's (wider windows show more, Hor+) or a preset's
    /// with black bars where the window differs.
    pub aspect: crate::display::Aspect,
    /// The 3D scene drawn at this percentage of the picture's size (50-200; 100 = as is).
    /// 2D stays at the picture's resolution.
    pub render_scale: u32,
    /// Exclusive fullscreen in this display mode (width, height, refresh rate in Hz);
    /// `None` = the desktop's.
    pub exclusive_mode: Option<(u32, u32, u32)>,
    /// Frame rate counter in the top-left corner.
    pub show_fps: bool,
    /// Live changes from the settings overlay.
    pub live: Option<Arc<LiveRender>>,
    /// The settings overlay, drawn over the game.
    pub menu: Option<crate::overlay::SharedMenu>,
    /// CRT emulation (`crt`), changed by the overlay.
    pub crt: Option<sr_crt::SharedCrt>,
}

impl Default for RenderSettings {
    fn default() -> Self {
        RenderSettings {
            filter: Filter::Nearest,
            vsync: true,
            dump: None,
            aspect: crate::display::Aspect::Classic4x3,
            render_scale: 100,
            exclusive_mode: None,
            show_fps: false,
            live: None,
            menu: None,
            crt: None,
        }
    }
}

struct Targets {
    width: u32,
    height: u32,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    dsv: ID3D11DepthStencilView,
    /// Render scale: where 3D polygons drew since the last composition (R8, 1 = drawn).
    cov: Option<(ID3D11RenderTargetView, ID3D11ShaderResourceView)>,
}

/// Render scale: the picture at full resolution (see the module documentation).
struct OutTarget {
    width: u32,
    height: u32,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

fn viewport(w: u32, h: u32) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 }
}

/// Widescreen: the columns of a `width`-pixel target outside the game's 4:3 area (the
/// game's `game_w` columns widened by `ext` on each side): `0..left` and `right..width`.
/// The 4:3 area spans `ext * sx .. (ext + game_w) * sx` as `picture` places a 640 x 480
/// picture there; a pixel is the picture's when its centre is inside. (Rounding the left
/// edge down instead left a column on each side that neither the picture nor the clear
/// touched at 1280 x 720, where the edge comes out at 159.99998: trails of the name entry's
/// spinning letters stayed there.)
fn side_columns(width: u32, game_w: u32, ext: f32) -> (i32, i32) {
    let sx = width as f32 / (game_w as f32 + 2.0 * ext);
    let left = ext * sx;
    let right = left + game_w as f32 * sx;
    (((left - 0.5).ceil() as i32).max(0), ((right - 0.5).ceil() as i32).min(width as i32))
}

/// Swap chain flags (the same at creation and on every resize).
/// The frame-latency waitable object is not allowed in exclusive fullscreen, so the swap
/// chain is made without it for that mode.
fn swap_flags(tearing: bool, waitable: bool) -> DXGI_SWAP_CHAIN_FLAG {
    let t = if tearing { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 } else { 0 };
    let w = if waitable { DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 } else { 0 };
    DXGI_SWAP_CHAIN_FLAG(t | w)
}

/// Create the flip-model swap chain for `hwnd`; with `waitable`, also its frame-latency
/// object (latency 1). DXGI must not handle Alt+Enter (it would switch to exclusive
/// fullscreen and change the display mode) or react to window changes: the window and the
/// renderer handle the modes themselves.
unsafe fn create_swap_chain(
    factory: &IDXGIFactory2,
    device: &ID3D11Device,
    hwnd: HWND,
    size: (u32, u32),
    tearing: bool,
    waitable: bool,
) -> Result<(IDXGISwapChain1, Option<windows::Win32::Foundation::HANDLE>), String> {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: size.0.max(1),
        Height: size.1.max(1),
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_NONE,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: swap_flags(tearing, waitable).0 as u32,
        ..Default::default()
    };
    unsafe {
        let swap = factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None).map_err(err)?;
        let parent: IDXGIFactory1 = swap.GetParent().unwrap_or_else(|_| factory.cast().unwrap());
        let _ = parent.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);
        let latency_wait = if waitable {
            swap.cast::<IDXGISwapChain2>().ok().and_then(|s2| {
                let _ = s2.SetMaximumFrameLatency(1);
                let h = s2.GetFrameLatencyWaitableObject();
                (!h.is_invalid()).then_some(h)
            })
        } else {
            // blocking presents, at most one frame queued
            if let Ok(d1) = device.cast::<IDXGIDevice1>() {
                let _ = d1.SetMaximumFrameLatency(1);
            }
            None
        };
        Ok((swap, latency_wait))
    }
}

/// The current display mode (width, height, refresh rate in Hz) of the monitor `hwnd` is on.
fn desktop_mode(hwnd: HWND) -> Option<(u32, u32, u32)> {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow};
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi as *mut _ as *mut _).as_bool() {
            return None;
        }
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !EnumDisplaySettingsW(windows::core::PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            return None;
        }
        // the size from the monitor rectangle (the window covers it in real pixels; the
        // display-settings size can be scaled for DPI), the refresh rate from the settings
        let r = mi.monitorInfo.rcMonitor;
        Some(((r.right - r.left) as u32, (r.bottom - r.top) as u32, dm.dmDisplayFrequency))
    }
}

/// Refresh interval of the monitor `hwnd` is on (its current display mode).
fn refresh_period(hwnd: HWND) -> std::time::Duration {
    use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow};
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let mut hz = 60;
        if GetMonitorInfoW(mon, &mut mi as *mut _ as *mut _).as_bool() {
            let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            if EnumDisplaySettingsW(windows::core::PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() && dm.dmDisplayFrequency > 1 {
                hz = dm.dmDisplayFrequency;
            }
        }
        std::time::Duration::from_secs_f64(1.0 / hz as f64)
    }
}

pub struct D3dBackend {
    _hwnd: HWND,
    window_size: Arc<AtomicU64>,
    settings: RenderSettings,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    ctx1: ID3D11DeviceContext1,
    swap: IDXGISwapChain1,
    tearing: bool,
    /// Signalled when the swap chain can take a frame without blocking (frame latency 1).
    latency_wait: Option<windows::Win32::Foundation::HANDLE>,
    /// The window wants exclusive fullscreen (see `Window::exclusive`), and whether the
    /// swap chain has it.
    want_exclusive: Arc<std::sync::atomic::AtomicBool>,
    exclusive: bool,
    /// For recreating the swap chain (exclusive fullscreen needs other flags).
    factory: IDXGIFactory2,
    hwnd: HWND,
    /// Exclusive fullscreen: the display's refresh interval (VSync pacing without the
    /// waitable object).
    refresh: std::time::Duration,
    /// Exclusive fullscreen: when the last present returned (about a vertical blank).
    last_present: Option<std::time::Instant>,
    /// Exclusive fullscreen: the display mode's size (the buffers follow it).
    exclusive_size: Option<(u32, u32)>,
    /// Exclusive fullscreen: the desktop's mode when it was taken (to return to "desktop"),
    /// the mode asked for when the display was last set (`RenderSettings::exclusive_mode`),
    /// and when the request last changed (a change applies once it has rested a second, so
    /// that stepping through the list does not switch the display at every step).
    desktop: Option<(u32, u32, u32)>,
    mode_applied: Option<(u32, u32, u32)>,
    mode_changed: std::time::Instant,
    /// Swap chains made after the first (mode changes).
    recreations: u32,
    /// Exclusive fullscreen wanted but not held: when taking it last failed (tried again
    /// half a second later), and whether waiting for the foreground was logged.
    exclusive_failed: Option<std::time::Instant>,
    exclusive_waiting: bool,
    /// `wait_ready` already took the slot for the next present. (Every present takes one,
    /// or the object's count runs ahead and waiting stops meaning anything.)
    ready_taken: bool,
    back: Option<ID3D11RenderTargetView>,
    back_size: (u32, u32),
    scene: Option<Targets>,
    /// Render scale other than 100 %: the full-resolution picture.
    out: Option<OutTarget>,
    /// Render scale: 3D drew into the scene since its last composition into `out`.
    pending_3d: bool,
    /// Render scale: the 3D layer composed over `out` (premultiplied by its coverage).
    ps_resolve: ID3D11PixelShader,
    blend_premul: ID3D11BlendState,
    vs_blit: ID3D11VertexShader,
    ps_blit: ID3D11PixelShader,
    /// The game's picture (`draw_picture`).
    ps_picture: ID3D11PixelShader,
    cb_picture: ID3D11Buffer,
    /// A fade of the 3D under the picture (`draw_dim`).
    ps_dim: ID3D11PixelShader,
    cb_blit: ID3D11Buffer,
    raster: ID3D11RasterizerState,
    /// Clamped, without mipmaps: nearest and bilinear.
    point: ID3D11SamplerState,
    linear: ID3D11SamplerState,
    /// The game's picture as a texture, and its size.
    picture: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32, u32)>,
    /// The shades' textures by `Shade::key`, and the frame each was last drawn in.
    shades: HashMap<u64, (ID3D11ShaderResourceView, u64)>,
    game: (u32, u32),
    /// Widescreen extension in game pixels on each side (0 = 4:3).
    ext: f32,
    /// The sides outside the game's 4:3 area are cleared before the next frame's first
    /// drawing (`clear_sides`), not right after the present: the frame shown stays whole
    /// until then.
    sides_pending: bool,
    painter: Option<crate::overlay::Painter>,
    /// Frame rate counter: window start, presents in it, the value shown.
    fps_count: (Option<std::time::Instant>, u32, f32),
    pub frames: u64,
    /// The Modern Renderer, created by the first scene.
    native: Option<crate::native::NativeRenderer>,
    /// `SR_D3D_DEBUG`: the debug layer's message queue, and messages logged so far.
    info_queue: Option<ID3D11InfoQueue>,
    debug_messages: u64,
    /// CRT emulation (`crt`).
    crt: sr_crt::Stage,
}

// The backend is created on the main thread and then used only by the guest thread.
unsafe impl Send for D3dBackend {}

fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>, String> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let r = D3DCompile(
            SHADER.as_ptr() as *const _,
            SHADER.len(),
            s!("picture.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(e) = r {
            let msg = errors
                .map(|b: windows::Win32::Graphics::Direct3D::ID3DBlob| {
                    String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).to_string()
                })
                .unwrap_or_default();
            return Err(format!("shader compile failed: {e} {msg}"));
        }
        let b = code.unwrap();
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

fn err(e: windows::core::Error) -> String {
    e.to_string()
}

impl D3dBackend {
    pub fn new(window: &crate::window::Window, settings: RenderSettings) -> Result<D3dBackend, String> {
        unsafe {
            let hwnd = HWND(window.hwnd as *mut _);
            let mut device = None;
            let mut ctx = None;
            // SR_D3D_DEBUG=1 (diagnostics): the Direct3D debug layer, its messages in the log
            let debug = std::env::var_os("SR_D3D_DEBUG").is_some();
            let flags = D3D11_CREATE_DEVICE_FLAG(D3D11_CREATE_DEVICE_BGRA_SUPPORT.0 | if debug { D3D11_CREATE_DEVICE_DEBUG.0 } else { 0 });
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                flags,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .map_err(err)?;
            let device: ID3D11Device = device.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let ctx1: ID3D11DeviceContext1 = ctx.cast().map_err(err)?;

            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(err)?;
            let tearing = factory
                .cast::<IDXGIFactory5>()
                .map(|f5| {
                    let mut allow = windows::core::BOOL(0);
                    f5.CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING, &mut allow as *mut _ as *mut _, 4).is_ok() && allow.as_bool()
                })
                .unwrap_or(false);
            // exclusive fullscreen at start: no waitable object (see swap_flags)
            let waitable = !window.exclusive.load(Ordering::Relaxed);
            let (swap, latency_wait) = create_swap_chain(&factory, &device, hwnd, window.client_size(), tearing, waitable)?;

            let vs_code = compile(s!("vs_blit"), s!("vs_5_0"))?;
            let mut vs_blit = None;
            device.CreateVertexShader(&vs_code, None, Some(&mut vs_blit)).map_err(err)?;
            let pixel_shader = |entry: PCSTR| -> Result<ID3D11PixelShader, String> {
                let code = compile(entry, s!("ps_5_0"))?;
                let mut ps = None;
                device.CreatePixelShader(&code, None, Some(&mut ps)).map_err(err)?;
                Ok(ps.unwrap())
            };
            let (ps_blit, ps_resolve) = (pixel_shader(s!("ps_blit"))?, pixel_shader(s!("ps_resolve"))?);
            let (ps_picture, ps_dim) = (pixel_shader(s!("ps_picture"))?, pixel_shader(s!("ps_dim"))?);
            // premultiplied "over" (the 3D layer's composition)
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_premul = None;
            device.CreateBlendState(&bd, Some(&mut blend_premul)).map_err(err)?;

            let buffer = |size: u32, bind: D3D11_BIND_FLAG| -> Result<ID3D11Buffer, String> {
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: size,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: bind.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                };
                let mut b = None;
                device.CreateBuffer(&desc, None, Some(&mut b)).map_err(err)?;
                Ok(b.unwrap())
            };
            let cb_blit = buffer(16, D3D11_BIND_CONSTANT_BUFFER)?;
            let cb_picture = buffer(32, D3D11_BIND_CONSTANT_BUFFER)?;
            let sampler = |filter: D3D11_FILTER| -> Result<ID3D11SamplerState, String> {
                let desc = D3D11_SAMPLER_DESC {
                    Filter: filter,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_WRAP,
                    MaxAnisotropy: 1,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    ..Default::default()
                };
                let mut s = None;
                device.CreateSamplerState(&desc, Some(&mut s)).map_err(err)?;
                Ok(s.unwrap())
            };
            let (point, linear) = (sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?, sampler(D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT)?);

            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ScissorEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device.CreateRasterizerState(&rd, Some(&mut raster)).map_err(err)?;

            let crt = sr_crt::Stage::new(settings.crt.clone());
            let mut b = D3dBackend {
                _hwnd: hwnd,
                window_size: window.size.clone(),
                want_exclusive: window.exclusive.clone(),
                exclusive: false,
                factory: factory.clone(),
                hwnd,
                refresh: {
                    let r = refresh_period(hwnd);
                    sr_runtime::info!("display: the window's monitor refreshes at {:.0} Hz", 1.0 / r.as_secs_f64());
                    r
                },
                last_present: None,
                exclusive_size: None,
                desktop: None,
                mode_applied: None,
                mode_changed: std::time::Instant::now(),
                recreations: 0,
                exclusive_failed: None,
                exclusive_waiting: false,
                settings,
                device,
                ctx,
                ctx1,
                swap,
                tearing,
                latency_wait,
                ready_taken: false,
                back: None,
                back_size: (0, 0),
                scene: None,
                out: None,
                pending_3d: false,
                ps_resolve,
                blend_premul: blend_premul.unwrap(),
                vs_blit: vs_blit.unwrap(),
                ps_blit,
                ps_picture,
                cb_picture,
                ps_dim,
                cb_blit,
                raster: raster.unwrap(),
                point,
                linear,
                picture: None,
                shades: HashMap::new(),
                game: (640, 480),
                ext: 0.0,
                sides_pending: false,
                painter: None,
                fps_count: (None, 0, 0.0),
                frames: 0,
                native: None,
                info_queue: None,
                debug_messages: 0,
                crt,
            };
            if debug {
                b.info_queue = b.device.cast::<ID3D11InfoQueue>().ok();
                sr_runtime::info!("display: Direct3D debug layer {}", if b.info_queue.is_some() { "on" } else { "not available" });
            }
            b.resize_if_needed()?;
            Ok(b)
        }
    }

    /// The rectangle of the window the picture is shown in: the whole window (Auto, at
    /// least 4:3) or the aspect preset's shape with black bars (`display::view_rect`).
    fn present_rect(&self) -> (u32, u32, u32, u32) {
        crate::display::view_rect(self.back_size, self.game, self.settings.aspect)
    }

    /// The output's display mode closest to `(w, h, hz)` if it has that resolution.
    fn find_mode(&self, out: &IDXGIOutput, (w, h, hz): (u32, u32, u32)) -> Option<DXGI_MODE_DESC> {
        let want = DXGI_MODE_DESC {
            Width: w,
            Height: h,
            RefreshRate: DXGI_RATIONAL { Numerator: hz, Denominator: 1 },
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            ..Default::default()
        };
        let mut mode = DXGI_MODE_DESC::default();
        let found = unsafe { out.FindClosestMatchingMode(&want, &mut mode, &self.device) }.is_ok();
        (found && mode.Width == w && mode.Height == h).then_some(mode)
    }

    /// Exclusive fullscreen: the mode to use, the one asked for or else the desktop's.
    fn exclusive_target(&self, out: &IDXGIOutput) -> Option<DXGI_MODE_DESC> {
        if let Some(m) = self.settings.exclusive_mode {
            match self.find_mode(out, m) {
                Some(d) => return Some(d),
                None => sr_runtime::warn!("display: the display offers no {}x{} at {} Hz: using the desktop's mode", m.0, m.1, m.2),
            }
        }
        let d = self.desktop?;
        let found = self.find_mode(out, d);
        if found.is_none() {
            sr_runtime::warn!("display: no exclusive mode matches the desktop ({}x{} at {} Hz)", d.0, d.1, d.2);
        }
        found
    }

    /// Exclusive fullscreen is on: switch the display to `mode`, the buffers follow.
    fn set_exclusive_mode(&mut self, mode: &DXGI_MODE_DESC) -> String {
        let _ = unsafe { self.swap.ResizeTarget(mode) };
        let r = mode.RefreshRate;
        if r.Numerator > 0 && r.Denominator > 0 {
            self.refresh = std::time::Duration::from_secs_f64(r.Denominator as f64 / r.Numerator as f64);
        }
        self.exclusive_size = Some((mode.Width, mode.Height));
        self.back_size = (0, 0);
        format!("{}x{} at {:.2} Hz", mode.Width, mode.Height, r.Numerator as f64 / r.Denominator.max(1) as f64)
    }

    /// Exclusive fullscreen is on and another mode was asked for (and has rested a second):
    /// switch to it.
    fn follow_exclusive_mode(&mut self) {
        if !self.exclusive || self.mode_applied == self.settings.exclusive_mode || self.mode_changed.elapsed() < std::time::Duration::from_secs(1) {
            return;
        }
        self.mode_applied = self.settings.exclusive_mode;
        let Ok(out) = (unsafe { self.swap.GetContainingOutput() }) else { return };
        if let Some(mode) = self.exclusive_target(&out) {
            let text = self.set_exclusive_mode(&mode);
            sr_runtime::info!("display: exclusive fullscreen now {text}");
        }
    }

    /// Take or give back exclusive fullscreen as the window asks.
    fn follow_exclusive(&mut self) {
        let want = self.want_exclusive.load(Ordering::Relaxed);
        // (not exclusive but still without the waitable object, e.g. exclusive was refused:
        // make the usual swap chain again, a few attempts at most)
        let restore_waitable = !want && self.latency_wait.is_none() && self.recreations < 4;
        if want == self.exclusive && !restore_waitable {
            return;
        }
        // DXGI gives the display only to the window in the foreground (otherwise
        // DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, e.g. started from another program while the user
        // works in a third one): until the game is in front it stays a borderless window and
        // presents as such; a refused attempt is repeated at most twice a second (each one
        // resets the pipeline, the window's size and the buffers; they were made at every
        // present, thousands in a minute)
        if want && !self.exclusive {
            let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } == self.hwnd;
            if !front {
                if !std::mem::replace(&mut self.exclusive_waiting, true) {
                    sr_runtime::debug!("display: exclusive fullscreen waits for the game to be in the foreground");
                }
                return;
            }
            self.exclusive_waiting = false;
            if self.exclusive_failed.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500)) {
                return;
            }
        }
        unsafe {
            self.ctx.OMSetRenderTargets(None, None);
            self.back = None;
            self.ctx.ClearState();
            self.ctx.Flush();
            if !want {
                let t = std::time::Instant::now();
                let r = self.swap.SetFullscreenState(false, None);
                sr_runtime::debug!("display: leaving exclusive fullscreen: {r:?} in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                self.exclusive = false;
            }
            // the swap chain flags differ between the modes: make a new one
            let waitable = !want;
            if waitable != self.latency_wait.is_some() {
                let size = (self.back_size.0.max(1), self.back_size.1.max(1));
                // a window can have only one flip-model swap chain: release the old one
                // before making the new one (and fall back to the old flags if that fails)
                if let Some(p) = &self.painter {
                    p.forget();
                }
                // SAFETY: self.swap is overwritten below before it is used again.
                drop(std::ptr::read(&self.swap));
                self.ctx.Flush();
                let made = create_swap_chain(&self.factory, &self.device, self.hwnd, size, self.tearing, waitable)
                    .or_else(|e| {
                        sr_runtime::warn!("display: cannot recreate the swap chain ({e})");
                        create_swap_chain(&self.factory, &self.device, self.hwnd, size, self.tearing, !waitable)
                    })
                    .expect("cannot recreate the swap chain");
                std::ptr::write(&mut self.swap, made.0);
                self.recreations += 1;
                self.latency_wait = made.1;
                self.ready_taken = false;
                if waitable != self.latency_wait.is_some() {
                    self.want_exclusive.store(self.exclusive, Ordering::Relaxed);
                    self.back_size = (0, 0);
                    return;
                }
            }
            if !want {
                sr_runtime::info!("display: exclusive fullscreen off");
                self.back_size = (0, 0);
                return;
            }
            // the display mode asked for (`exclusive_mode`), by default the desktop's (DXGI
            // would otherwise pick a refresh rate itself, e.g. 24 Hz on a 4K display); never
            // a resolution that was not asked for
            let output = self.swap.GetContainingOutput().ok();
            self.exclusive_size = None;
            self.desktop = desktop_mode(self.hwnd);
            self.mode_applied = self.settings.exclusive_mode;
            let Some(mode) = output.as_ref().and_then(|out| self.exclusive_target(out)) else {
                sr_runtime::warn!("display: no exclusive display mode to use: staying borderless");
                self.want_exclusive.store(false, Ordering::Relaxed);
                self.back_size = (0, 0);
                return;
            };
            let mode_text = self.set_exclusive_mode(&mode);
            match self.swap.SetFullscreenState(want, output.as_ref()) {
                Ok(()) => {
                    self.exclusive = want;
                    self.last_present = None;
                    self.exclusive_failed = None;
                    sr_runtime::info!("display: exclusive fullscreen on ({mode_text})");
                }
                Err(e) => {
                    // not possible now: stay as we are and try again half a second later
                    self.exclusive_failed = Some(std::time::Instant::now());
                    if want {
                        sr_runtime::debug!("display: exclusive fullscreen not available now ({e})");
                    }
                }
            }
        }
        // the buffers are recreated at the new size
        self.back_size = (0, 0);
    }

    fn resize_if_needed(&mut self) -> Result<(), String> {
        self.follow_exclusive();
        self.follow_exclusive_mode();
        let v = self.window_size.load(Ordering::Relaxed);
        let (w, h) = match (self.exclusive, self.exclusive_size) {
            (true, Some(s)) => s,
            _ => (((v >> 32) as u32).max(1), (v as u32).max(1)),
        };
        if (w, h) != self.back_size || self.back.is_none() {
            unsafe {
                self.ctx.OMSetRenderTargets(None, None);
                self.back = None;
                if let Some(p) = &self.painter {
                    p.forget();
                }
                self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, swap_flags(self.tearing, self.latency_wait.is_some())).map_err(err)?;
                let bb: ID3D11Texture2D = self.swap.GetBuffer(0).map_err(err)?;
                let mut rtv = None;
                self.device.CreateRenderTargetView(&bb, None, Some(&mut rtv)).map_err(err)?;
                self.back = rtv;
            }
            self.back_size = (w, h);
        }
        // the picture (pw x ph) and the 3D scene at the render scale (sw x sh)
        let (_, _, pw, ph) = self.present_rect();
        // CRT emulation on: the whole frame at the shader's input size (`crt`)
        let crt = self.crt_input((pw, ph));
        let scaled = crt.is_none() && self.settings.render_scale != 100;
        let (sw, sh) = crt.unwrap_or_else(|| crate::display::render_size((pw, ph), self.settings.render_scale));
        let new_scene = self.scene.as_ref().is_none_or(|s| s.width != sw || s.height != sh || s.cov.is_some() != scaled);
        let new_out = scaled && self.out.as_ref().is_none_or(|o| o.width != pw || o.height != ph);
        if new_scene || new_out || (!scaled && self.out.is_some()) {
            // the picture so far, carried over scaled (a paused game shows it while the
            // settings change)
            let old = self.out.as_ref().map(|o| (o.srv.clone(), o.width, o.height)).or_else(|| self.scene.as_ref().map(|s| (s.srv.clone(), s.width, s.height)));
            if new_scene {
                self.create_scene(sw, sh, scaled)?;
            }
            self.out = None;
            if scaled {
                self.out = Some(self.create_out(pw, ph)?);
            }
            if let Some(old) = old {
                self.carry_over(&old, new_scene);
            }
            self.pending_3d = false;
            if new_scene || new_out {
                sr_runtime::info!(
                    "display: picture {pw}x{ph}, 3D scene {sw}x{sh} ({}%), {:?}",
                    self.settings.render_scale,
                    self.settings.aspect
                );
            }
        }
        self.ext = crate::display::extension(self.game, self.settings.aspect, (pw, ph));
        sr_runtime::view::set_ext(self.ext);
        sr_runtime::view::set_scale(sh as f32 / self.game.1 as f32);
        Ok(())
    }

    /// Draw the previous picture (`old`: view, width, height) into the new targets, scaled to
    /// fit with its shape kept: the scene (when it was replaced) and the full-resolution
    /// picture.
    fn carry_over(&mut self, (old, ow, oh): &(ID3D11ShaderResourceView, u32, u32), scene: bool) {
        let mut targets = Vec::new();
        if let (true, Some(s)) = (scene, &self.scene) {
            targets.push((s.rtv.clone(), s.width, s.height));
        }
        if let Some(o) = &self.out {
            targets.push((o.rtv.clone(), o.width, o.height));
        }
        for (rtv, w, h) in targets {
            let k = (w as f32 / (*ow).max(1) as f32).min(h as f32 / (*oh).max(1) as f32);
            let (vw, vh) = (*ow as f32 * k, *oh as f32 * k);
            unsafe {
                self.ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None);
                self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: ((w as f32 - vw) / 2.0).floor(),
                    TopLeftY: ((h as f32 - vh) / 2.0).floor(),
                    Width: vw,
                    Height: vh,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]));
                self.ctx.RSSetScissorRects(Some(&[RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }]));
            }
            self.draw_fullscreen(old, true);
        }
        unsafe { self.ctx.PSSetShaderResources(0, Some(&[None])) };
        self.bind_scene();
    }

    fn create_out(&mut self, w: u32, h: u32) -> Result<OutTarget, String> {
        unsafe {
            let td = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let mut color = None;
            self.device.CreateTexture2D(&td, None, Some(&mut color)).map_err(err)?;
            let color = color.unwrap();
            let (mut rtv, mut srv) = (None, None);
            self.device.CreateRenderTargetView(&color, None, Some(&mut rtv)).map_err(err)?;
            self.device.CreateShaderResourceView(&color, None, Some(&mut srv)).map_err(err)?;
            let o = OutTarget { width: w, height: h, rtv: rtv.unwrap(), srv: srv.unwrap() };
            self.ctx.ClearRenderTargetView(&o.rtv, &[0.0, 0.0, 0.0, 1.0]);
            Ok(o)
        }
    }

    fn create_scene(&mut self, w: u32, h: u32, coverage: bool) -> Result<(), String> {
        unsafe {
            let td = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let mut color = None;
            self.device.CreateTexture2D(&td, None, Some(&mut color)).map_err(err)?;
            let color = color.unwrap();
            let mut rtv = None;
            let mut srv = None;
            self.device.CreateRenderTargetView(&color, None, Some(&mut rtv)).map_err(err)?;
            self.device.CreateShaderResourceView(&color, None, Some(&mut srv)).map_err(err)?;
            let dd = D3D11_TEXTURE2D_DESC {
                Format: DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
                BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
                ..td
            };
            let mut depth = None;
            self.device.CreateTexture2D(&dd, None, Some(&mut depth)).map_err(err)?;
            let mut dsv = None;
            self.device.CreateDepthStencilView(&depth.unwrap(), None, Some(&mut dsv)).map_err(err)?;
            let cov = if coverage {
                let cd = D3D11_TEXTURE2D_DESC { Format: DXGI_FORMAT_R8_UNORM, ..td };
                let mut c = None;
                self.device.CreateTexture2D(&cd, None, Some(&mut c)).map_err(err)?;
                let c = c.unwrap();
                let (mut crtv, mut csrv) = (None, None);
                self.device.CreateRenderTargetView(&c, None, Some(&mut crtv)).map_err(err)?;
                self.device.CreateShaderResourceView(&c, None, Some(&mut csrv)).map_err(err)?;
                self.ctx.ClearRenderTargetView(crtv.as_ref().unwrap(), &[0.0; 4]);
                Some((crtv.unwrap(), csrv.unwrap()))
            } else {
                None
            };
            let t = Targets { width: w, height: h, rtv: rtv.unwrap(), srv: srv.unwrap(), dsv: dsv.unwrap(), cov };
            self.ctx.ClearRenderTargetView(&t.rtv, &[0.0, 0.0, 0.0, 1.0]);
            self.ctx.ClearDepthStencilView(&t.dsv, (D3D11_CLEAR_DEPTH.0 | D3D11_CLEAR_STENCIL.0) as u32, 0.0, 0);
            self.scene = Some(t);
        }
        Ok(())
    }

    /// Render scale: compose the 3D drawn into the scene since the last time over the
    /// full-resolution picture, where the coverage target marks it, filtered from the
    /// scene's size to the picture's (`ps_resolve`); then start the next layer.
    fn resolve_3d(&mut self) {
        if !std::mem::take(&mut self.pending_3d) {
            return;
        }
        let (Some(s), Some(o)) = (&self.scene, &self.out) else { return };
        let Some((cov_rtv, cov_srv)) = &s.cov else { return };
        let k = [s.width as f32 / o.width as f32, s.height as f32 / o.height as f32, 0.0, 0.0];
        let (o_rtv, ow, oh) = (o.rtv.clone(), o.width, o.height);
        let (scene_srv, cov_rtv, cov_srv) = (s.srv.clone(), cov_rtv.clone(), cov_srv.clone());
        self.upload_cb(&self.cb_blit, &k);
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(o_rtv)]), None);
            self.ctx.RSSetViewports(Some(&[viewport(ow, oh)]));
            self.ctx.RSSetScissorRects(Some(&[RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 }]));
            self.ctx.GSSetShader(None, None);
            self.ctx.IASetInputLayout(None);
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_blit, None);
            self.ctx.PSSetShader(&self.ps_resolve, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb_blit.clone())]));
            self.ctx.PSSetShaderResources(0, Some(&[Some(scene_srv), Some(cov_srv)]));
            self.ctx.OMSetBlendState(&self.blend_premul, None, 0xffff_ffff);
            self.ctx.OMSetDepthStencilState(None, 0);
            self.ctx.RSSetState(&self.raster);
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None, None]));
            self.ctx.ClearRenderTargetView(&cov_rtv, &[0.0; 4]);
        }
        self.bind_scene();
    }

    fn bind_scene(&mut self) {
        let Some(s) = &self.scene else { return };
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(s.rtv.clone())]), &s.dsv);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: s.width as f32,
                Height: s.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
        }
    }

    fn upload_cb<T: Copy>(&self, buf: &ID3D11Buffer, v: &T) {
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if self.ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m)).is_ok() {
                std::ptr::copy_nonoverlapping(v as *const T as *const u8, m.pData as *mut u8, std::mem::size_of::<T>());
                self.ctx.Unmap(buf, 0);
            }
        }
    }

    /// Read the scene back and save it as PNG.
    fn dump_scene(&self, path: &std::path::Path) -> Result<(), String> {
        let Some(s) = &self.scene else { return Ok(()) };
        unsafe {
            let res: ID3D11Resource = s.srv.GetResource().map_err(err)?;
            self.dump_texture(&res.cast().map_err(err)?, path)
        }
    }

    /// `SR_SHOT="dir,every[,first,last]"`: save every n-th presented image (window contents with the overlay) as
    /// PNG, presents first..last only (diagnostics).
    fn dump_presented(&self) {
        static SPEC: std::sync::OnceLock<Option<(std::path::PathBuf, u64, u64, u64)>> = std::sync::OnceLock::new();
        let spec = SPEC.get_or_init(|| {
            let v = std::env::var("SR_SHOT").ok()?;
            let mut it = v.split(',');
            let d = it.next()?.to_string();
            let every = it.next().and_then(|n| n.parse().ok()).unwrap_or(60);
            let first = it.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let last = it.next().and_then(|n| n.parse().ok()).unwrap_or(u64::MAX);
            let _ = std::fs::create_dir_all(&d);
            Some((d.into(), every, first, last))
        });
        static COUNT: AtomicU64 = AtomicU64::new(0);
        if let Some((dir, every, first, last)) = spec {
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            if n % every.max(&1) == 0 && n >= *first && n <= *last {
                if let Ok(t) = unsafe { self.swap.GetBuffer::<ID3D11Texture2D>(0) } {
                    let _ = self.dump_texture(&t, &dir.join(format!("shot{n:06}.png")));
                }
            }
        }
    }

    fn dump_texture(&self, tex: &ID3D11Texture2D, path: &std::path::Path) -> Result<(), String> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let sd = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                ..desc
            };
            let mut staging = None;
            self.device.CreateTexture2D(&sd, None, Some(&mut staging)).map_err(err)?;
            let staging = staging.unwrap();
            self.ctx.CopyResource(&staging, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(err)?;
            let mut px = Vec::with_capacity((desc.Width * desc.Height) as usize);
            for y in 0..desc.Height {
                let row = (m.pData as *const u8).add((y * m.RowPitch) as usize) as *const u32;
                px.extend_from_slice(std::slice::from_raw_parts(row, desc.Width as usize));
            }
            self.ctx.Unmap(&staging, 0);
            std::fs::write(path, crate::png::encode(desc.Width, desc.Height, &px)).map_err(|e| e.to_string())
        }
    }

    /// Pick up settings changed in the overlay.
    fn apply_live(&mut self) {
        if let Some(l) = &self.settings.live {
            use std::sync::atomic::Ordering::Relaxed;
            self.settings.filter = match l.filter.load(Relaxed) {
                1 => Filter::Bilinear,
                _ => Filter::Nearest,
            };
            self.settings.vsync = l.vsync.load(Relaxed);
            self.settings.aspect = crate::display::Aspect::from_index(l.aspect.load(Relaxed) as usize);
            self.settings.render_scale = l.render_scale.load(Relaxed).clamp(crate::display::RENDER_SCALE_MIN, crate::display::RENDER_SCALE_MAX);
            let mode = crate::display::unpack_mode(l.exclusive_mode.load(Relaxed));
            if mode != self.settings.exclusive_mode {
                self.settings.exclusive_mode = mode;
                self.mode_changed = std::time::Instant::now();
            }
            self.settings.show_fps = l.show_fps.load(Relaxed);
        }
    }

    /// A frame starts drawing into the scene (any drawing call, or a swap with nothing
    /// drawn): the side clear left pending by the last swap (`sides_pending`) is done now.
    fn begin_drawing(&mut self) {
        if std::mem::take(&mut self.sides_pending) {
            self.clear_sides();
        }
    }

    /// Widescreen: clear the scene outside the game's 4:3 area for the next frame. A race's view covers it every
    /// frame; a menu's 640 x 480 picture does not. Done before the next frame's first drawing (`begin_drawing`).
    fn clear_sides(&mut self) {
        let Some(s) = &self.scene else { return };
        if self.ext < 0.5 {
            return;
        }
        // the scene, and at a render scale the full-resolution picture too
        let targets = std::iter::once((&s.rtv, s.width, s.height)).chain(self.out.as_ref().map(|o| (&o.rtv, o.width, o.height)));
        for (rtv, w, h) in targets {
            let (left, right) = side_columns(w, self.game.0, self.ext);
            let (w, h) = (w as i32, h as i32);
            if left <= 0 {
                continue;
            }
            let rects = [RECT { left: 0, top: 0, right: left, bottom: h }, RECT { left: right, top: 0, right: w, bottom: h }];
            unsafe { self.ctx1.ClearView(rtv, &[0.0, 0.0, 0.0, 1.0], Some(&rects)) };
        }
    }

    /// Forget the depths of the previous frame.
    fn clear_view_depth(&mut self) {
        if let Some(s) = &self.scene {
            unsafe { self.ctx.ClearDepthStencilView(&s.dsv, (D3D11_CLEAR_DEPTH.0 | D3D11_CLEAR_STENCIL.0) as u32, 0.0, 0) };
        }
    }

    /// Show the scene in the window (scaled), the overlay on top.
    fn present(&mut self) {
        self.apply_live();
        if let Err(e) = self.resize_if_needed() {
            sr_runtime::error!("display resize failed: {e}");
        }
        let Some(back) = self.back.clone() else { return };
        // at a render scale the full-resolution picture with the last 3D composed in
        self.resolve_3d();
        let Some(scene_srv) = self.out.as_ref().map(|o| o.srv.clone()).or_else(|| self.scene.as_ref().map(|s| s.srv.clone())) else { return };
        let (x, y, w, h) = self.present_rect();
        unsafe {
            self.ctx.OMSetRenderTargets(Some(&[Some(back.clone())]), None);
            self.ctx.ClearRenderTargetView(&back, &[0.0, 0.0, 0.0, 1.0]);
        }
        // CRT emulation: the shader draws the scene instead (`crt`)
        if !self.crt_draw(&scene_srv, &back, (x, y, w, h)) {
            unsafe {
                self.ctx.OMSetRenderTargets(Some(&[Some(back.clone())]), None);
                self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: x as f32,
                    TopLeftY: y as f32,
                    Width: w as f32,
                    Height: h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]));
                let (bw, bh) = self.back_size;
                self.ctx.RSSetScissorRects(Some(&[RECT { left: 0, top: 0, right: bw as i32, bottom: bh as i32 }]));
            }
            self.draw_fullscreen(&scene_srv, false);
        }
        if let Some(menu) = self.settings.menu.clone() {
            let m = menu.lock().unwrap();
            if m.open || m.toast_until.is_some_and(|t| std::time::Instant::now() < t) {
                if self.painter.is_none() {
                    self.painter = crate::overlay::Painter::new().map_err(|e| sr_runtime::warn!("overlay: {e}")).ok();
                }
                unsafe {
                    self.ctx.OMSetRenderTargets(None, None);
                    self.ctx.Flush();
                    if let (Some(p), Ok(surface)) = (&self.painter, self.swap.GetBuffer::<IDXGISurface>(0)) {
                        p.draw(&surface, self.back_size, &m);
                    }
                }
            }
        }
        if self.settings.show_fps {
            let now = std::time::Instant::now();
            let start = *self.fps_count.0.get_or_insert(now);
            self.fps_count.1 += 1;
            let dt = (now - start).as_secs_f32();
            if dt >= 0.5 {
                self.fps_count = (Some(now), 0, (self.fps_count.1 - 1) as f32 / dt);
            }
            if self.painter.is_none() {
                self.painter = crate::overlay::Painter::new().map_err(|e| sr_runtime::warn!("overlay: {e}")).ok();
            }
            unsafe {
                self.ctx.OMSetRenderTargets(None, None);
                self.ctx.Flush();
                if let (Some(p), Ok(surface)) = (&self.painter, self.swap.GetBuffer::<IDXGISurface>(0)) {
                    p.draw_fps(&surface, self.back_size, &format!("{:.0} fps", self.fps_count.2));
                }
            }
        } else {
            self.fps_count = (None, 0, 0.0);
        }
        self.dump_presented();
        if let Some(h) = self.latency_wait {
            if !std::mem::take(&mut self.ready_taken) {
                // VSync on: waits for the display like a blocking present would
                let t = std::time::Instant::now();
                unsafe { windows::Win32::System::Threading::WaitForSingleObjectEx(h, 1000, false) };
                if t.elapsed().as_millis() >= 250 {
                    sr_runtime::debug!("display: waited {:.0} ms for the display to take a frame", t.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
        unsafe {
            // tearing is implicit in exclusive fullscreen (the flag is not allowed there)
            let (sync, flags) = if self.settings.vsync {
                (1, DXGI_PRESENT(0))
            } else if self.tearing && !self.exclusive {
                (0, DXGI_PRESENT_ALLOW_TEARING)
            } else {
                (0, DXGI_PRESENT(0))
            };
            let tp = std::time::Instant::now();
            let hr = self.swap.Present(sync, flags);
            if tp.elapsed().as_millis() >= 250 {
                sr_runtime::debug!("display: Present took {:.0} ms ({hr:?}, exclusive {})", tp.elapsed().as_secs_f64() * 1000.0, self.exclusive);
            }
            if std::env::var_os("SR_FLUSH").is_some() {
                self.ctx.Flush();
            }
            // SR_PRESENT_LOG=n (diagnostics): timing of n presents from the 2000th on
            {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                static LIMIT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
                static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
                let limit = *LIMIT.get_or_init(|| std::env::var("SR_PRESENT_LOG").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
                let n = N.fetch_add(1, Ordering::Relaxed);
                let mut last = LAST.lock().unwrap();
                if limit > 0 && n >= 2000 && n < 2000 + limit {
                    let since = last.map_or(0.0, |l| (tp - l).as_secs_f64() * 1000.0);
                    sr_runtime::info!("present {n}: {since:.2} ms after the previous, Present() took {:.2} ms, hr {hr:?}", tp.elapsed().as_secs_f64() * 1000.0);
                }
                *last = Some(tp);
            }
            if self.exclusive {
                self.last_present = Some(std::time::Instant::now());
            }
            if hr != windows::core::HRESULT(0) {
                // e.g. DXGI_STATUS_OCCLUDED: not shown (another window is in front, minimised)
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = N.fetch_add(1, Ordering::Relaxed);
                if n < 5 || n % 500 == 0 {
                    let fg = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == self.hwnd;
                    let mode = if self.exclusive { "exclusive fullscreen" } else { "a window" };
                    sr_runtime::debug!("display: present in {mode} returned {hr:?} (foreground {fg}, {n} so far)");
                }
                // (a window that is leaving exclusive fullscreen anyway, deactivated, is left to
                // `follow_exclusive`)
                if self.exclusive && self.want_exclusive.load(Ordering::Relaxed) {
                    let mut full = windows::core::BOOL(0);
                    if self.swap.GetFullscreenState(Some(&mut full), None).is_ok() && !full.as_bool() {
                        // the display was taken from the swap chain without the window being
                        // deactivated first (another program took it): a borderless window
                        // again, exclusive taken again once the game is in the foreground
                        sr_runtime::info!("display: exclusive fullscreen lost ({hr:?}); taken again when the game is in the foreground");
                        self.exclusive = false;
                        self.back_size = (0, 0);
                    } else if hr == windows::Win32::Foundation::DXGI_STATUS_OCCLUDED {
                        // not shown, and the present did not wait for the display: wait a
                        // refresh here so that frames are not drawn as fast as possible
                        std::thread::sleep(self.refresh.min(std::time::Duration::from_millis(20)));
                    } else if hr == DXGI_ERROR_INVALID_CALL {
                        // (seen once as the display was taken away) the buffers are made
                        // again before the next present
                        self.back_size = (0, 0);
                    }
                }
            }
            {
                // presents per second and the longest gap between two presents, every 500
                // presents or 2 seconds (diagnostics; t: seconds since the first present)
                static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
                static MARK: std::sync::Mutex<Option<(std::time::Instant, u32, std::time::Instant, f64)>> = std::sync::Mutex::new(None);
                let now = std::time::Instant::now();
                let start = *START.get_or_init(|| now);
                let mut g = MARK.lock().unwrap();
                let (t, n, last, worst) = g.get_or_insert((now, 0, now, 0.0));
                *n += 1;
                *worst = worst.max((now - *last).as_secs_f64());
                *last = now;
                if *n == 500 || (now - *t).as_secs_f64() >= 2.0 {
                    let fg = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() == self.hwnd;
                    sr_runtime::debug!(
                        "presents: {:.1} per second, longest gap {:.1} ms (vsync {}, foreground {fg}, exclusive {}, t {:.1} s)",
                        *n as f64 / (now - *t).as_secs_f64().max(1e-6),
                        *worst * 1000.0,
                        self.settings.vsync,
                        self.exclusive,
                        (now - start).as_secs_f64()
                    );
                    *g = Some((now, 0, now, 0.0));
                }
            }
            // unbind the scene texture before it becomes a render target again
            self.ctx.PSSetShaderResources(0, Some(&[None]));
        }
        self.bind_scene();
    }

    /// The game's picture as a texture: its pixels where `mask` is true, transparent elsewhere.
    fn picture_texture(&mut self, (w, h): (u32, u32), pixels: &[u16], mask: &[bool]) -> Option<ID3D11ShaderResourceView> {
        if self.picture.as_ref().is_none_or(|p| (p.2, p.3) != (w, h)) {
            let td = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let (mut t, mut srv) = (None, None);
            unsafe {
                self.device.CreateTexture2D(&td, None, Some(&mut t)).ok()?;
                self.device.CreateShaderResourceView(t.as_ref()?, None, Some(&mut srv)).ok()?;
            }
            self.picture = Some((t?, srv?, w, h));
        }
        let rgba: Vec<u32> = pixels
            .iter()
            .zip(mask)
            .map(|(&p, &m)| {
                let p = p as u32;
                let r = ((p >> 11) << 3) | (p >> 13);
                let g = (((p >> 5) & 63) << 2) | ((p >> 9) & 3);
                let b = ((p & 31) << 3) | ((p >> 2) & 7);
                if m { r | g << 8 | b << 16 | 0xff00_0000 } else { 0 }
            })
            .collect();
        if rgba.len() != (w * h) as usize {
            return None;
        }
        let (tex, srv, _, _) = self.picture.as_ref()?;
        unsafe { self.ctx.UpdateSubresource(tex, 0, None, rgba.as_ptr() as *const _, w * 4, 0) };
        Some(srv.clone())
    }

    /// A shade into the bound target (`t_width` x `t_height` pixels showing the widened view), placed as the picture's
    /// parts are.
    fn draw_shade(&mut self, s: &Shade, (t_width, t_height): (u32, u32)) {
        let Some(srv) = self.shade_texture(s) else { return };
        let (gw, gh) = (self.game.0 as f32, self.game.1 as f32);
        let sx = t_width as f32 / (gw + 2.0 * self.ext);
        let sy = t_height as f32 / gh;
        let (left, width) = if s.anchor == 2 { (0.0, t_width as f32) } else { ((self.ext + s.anchor as f32 * self.ext) * sx, gw * sx) };
        let kx = width / gw;
        let (x, y, w, h) = (s.x as f32, s.y as f32, s.w as f32, s.h as f32);
        let scissor = RECT {
            left: ((left + x * kx).floor() as i32).max(0),
            top: ((y * sy).floor() as i32).max(0),
            right: ((left + (x + w) * kx).ceil() as i32).min(t_width as i32),
            bottom: (((y + h) * sy).ceil() as i32).min(t_height as i32),
        };
        if scissor.right <= scissor.left || scissor.bottom <= scissor.top {
            return;
        }
        unsafe {
            self.ctx.RSSetScissorRects(Some(&[scissor]));
            // (with the texture's transparent border, one texel on each side)
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: left + (x - 1.0) * kx,
                TopLeftY: (y - 1.0) * sy,
                Width: (w + 2.0) * kx,
                Height: (h + 2.0) * sy,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
        }
        self.draw_picture(&srv, (w + 2.0, h + 2.0), (kx, sy));
    }

    /// A shade's texture (made once), with a transparent border of one texel.
    fn shade_texture(&mut self, s: &Shade) -> Option<ID3D11ShaderResourceView> {
        if let Some(t) = self.shades.get_mut(&s.key) {
            t.1 = self.frames;
            return Some(t.0.clone());
        }
        if s.alpha.len() != (s.w * s.h) as usize {
            return None;
        }
        let (w, h) = (s.w + 2, s.h + 2);
        let mut px = vec![0u32; (w * h) as usize];
        for (from, to) in s.alpha.chunks_exact(s.w.max(1) as usize).zip(px.chunks_exact_mut(w as usize).skip(1)) {
            for (&a, p) in from.iter().zip(&mut to[1..]) {
                *p = (a as u32) << 24;
            }
        }
        let td = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: w * 4, SysMemSlicePitch: 0 };
        let (mut t, mut srv) = (None, None);
        unsafe {
            self.device.CreateTexture2D(&td, Some(&init), Some(&mut t)).ok()?;
            self.device.CreateShaderResourceView(&t?, None, Some(&mut srv)).ok()?;
        }
        let srv = srv?;
        // bounded: shades not drawn for a while go
        if self.shades.len() >= 1024 {
            let now = self.frames;
            self.shades.retain(|_, t| now.saturating_sub(t.1) < 300);
        }
        self.shades.insert(s.key, (srv.clone(), self.frames));
        Some(srv)
    }

    /// Draw `ps` over the viewport, blended premultiplied over the target.
    fn draw_over(&mut self, ps: &ID3D11PixelShader, cb: &ID3D11Buffer, srv: Option<&ID3D11ShaderResourceView>) {
        unsafe {
            self.ctx.GSSetShader(None, None);
            self.ctx.IASetInputLayout(None);
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_blit, None);
            self.ctx.PSSetShader(ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
            self.ctx.PSSetShaderResources(0, Some(&[srv.cloned()]));
            self.ctx.PSSetSamplers(0, Some(&[Some(self.linear.clone())]));
            self.ctx.OMSetBlendState(&self.blend_premul, None, 0xffff_ffff);
            self.ctx.OMSetDepthStencilState(None, 0);
            self.ctx.RSSetState(&self.raster);
            self.ctx.Draw(3, 0);
        }
    }

    /// The game's picture of `size` texels over the viewport (`ps_picture`), `scale` target pixels per texel: texel
    /// blocks of one size, their edges smoothed.
    fn draw_picture(&mut self, srv: &ID3D11ShaderResourceView, size: (f32, f32), scale: (f32, f32)) {
        self.upload_cb(&self.cb_picture, &[size.0, size.1, scale.0, scale.1, 0.0, 0.0, 0.0, 0.0]);
        self.draw_over(&self.ps_picture.clone(), &self.cb_picture.clone(), Some(srv));
    }

    /// Black of strength `dim` (of 255) over the whole target.
    fn draw_dim(&mut self, dim: u8) {
        self.upload_cb(&self.cb_blit, &[dim as f32 / 255.0, 0.0, 0.0, 0.0]);
        self.draw_over(&self.ps_dim.clone(), &self.cb_blit.clone(), None);
    }

    fn draw_fullscreen(&mut self, srv: &ID3D11ShaderResourceView, linear: bool) {
        let samp = if linear { self.linear.clone() } else { self.point.clone() };
        unsafe {
            self.ctx.GSSetShader(None, None);
            self.ctx.IASetInputLayout(None);
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs_blit, None);
            self.ctx.PSSetShader(&self.ps_blit, None);
            self.ctx.PSSetShaderResources(0, Some(&[Some(srv.clone())]));
            self.ctx.PSSetSamplers(0, Some(&[Some(samp)]));
            self.ctx.OMSetBlendState(None, None, 0xffff_ffff);
            self.ctx.OMSetDepthStencilState(None, 0);
            self.ctx.RSSetState(&self.raster);
            self.ctx.Draw(3, 0);
        }
    }

    /// `SR_D3D_DEBUG`: log the debug layer's messages (the first 200; then a count every
    /// 1000 frames).
    fn drain_debug_messages(&mut self) {
        let Some(q) = &self.info_queue else { return };
        unsafe {
            let n = q.GetNumStoredMessages();
            for i in 0..n {
                let mut len = 0usize;
                if q.GetMessage(i, None, &mut len).is_err() || len == 0 {
                    continue;
                }
                let mut buf = vec![0u64; len.div_ceil(8)];
                let msg = buf.as_mut_ptr() as *mut D3D11_MESSAGE;
                if q.GetMessage(i, Some(msg), &mut len).is_ok() {
                    self.debug_messages += 1;
                    if self.debug_messages <= 200 {
                        let m = &*msg;
                        let text = String::from_utf8_lossy(std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength.saturating_sub(1)));
                        sr_runtime::warn!("d3d debug (severity {}, id {}): {text}", m.Severity.0, m.ID.0);
                    }
                }
            }
            q.ClearStoredMessages();
        }
        if self.frames % 1000 == 0 {
            sr_runtime::info!("d3d debug: {} messages so far (frame {})", self.debug_messages, self.frames);
        }
    }
}

impl Backend for D3dBackend {
    fn open(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.game = (width, height);
        self.resize_if_needed()?;
        self.bind_scene();
        Ok(())
    }

    fn picture(&mut self, (w, h): (u32, u32), pixels: &[u16], mask: &[bool], parts: &[Part], dim: u8, shades: &[Shade]) {
        if self.scene.is_none() {
            return;
        }
        self.begin_drawing();
        let srv = self.picture_texture((w, h), pixels, mask);
        // the scene; at a render scale the 3D drawn so far goes into the full-resolution
        // picture first, and the image is drawn there too (crisp)
        self.resolve_3d();
        let s = self.scene.as_ref().unwrap();
        let mut targets = vec![(s.rtv.clone(), s.width, s.height)];
        targets.extend(self.out.as_ref().map(|o| (o.rtv.clone(), o.width, o.height)));
        for (rtv, t_width, t_height) in targets {
            unsafe { self.ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None) };
            if dim > 0 {
                unsafe {
                    self.ctx.RSSetViewports(Some(&[viewport(t_width, t_height)]));
                    self.ctx.RSSetScissorRects(Some(&[RECT { left: 0, top: 0, right: t_width as i32, bottom: t_height as i32 }]));
                }
                self.draw_dim(dim);
            }
            for s in shades {
                self.draw_shade(s, (t_width, t_height));
            }
            let Some(srv) = &srv else { continue };
            let sx = t_width as f32 / (self.game.0 as f32 + 2.0 * self.ext);
            let sy = t_height as f32 / h.max(1) as f32;
            for p in parts {
                // the picture covers the game's 4:3 area in the middle of the view; parts of the HUD anchored to a
                // side move by the widescreen extension
                let left = (self.ext + p.anchor as f32 * self.ext) * sx;
                let width = self.game.0 as f32 * sx;
                let kx = width / w.max(1) as f32;
                unsafe {
                    self.ctx.RSSetScissorRects(Some(&[RECT {
                        left: (left + p.x0 as f32 * kx).floor() as i32,
                        top: (p.y0 as f32 * sy).floor() as i32,
                        right: (left + p.x1 as f32 * kx).ceil() as i32,
                        bottom: (p.y1 as f32 * sy).ceil() as i32,
                    }]));
                    self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                        TopLeftX: left,
                        TopLeftY: 0.0,
                        Width: width,
                        Height: t_height as f32,
                        MinDepth: 0.0,
                        MaxDepth: 1.0,
                    }]));
                }
                self.draw_picture(srv, (w as f32, h as f32), (kx, sy));
            }
        }
        self.bind_scene();
    }

    fn swap(&mut self) {
        // a frame that drew nothing shows the scene with its sides cleared
        if self.scene.is_some() {
            self.begin_drawing();
        }
        if let Some((dir, every)) = &self.settings.dump {
            if self.frames % every.max(&1) == 0 {
                let path = dir.join(format!("frame{:06}.png", self.frames));
                if let Err(e) = self.dump_scene(&path) {
                    sr_runtime::warn!("frame dump failed: {e}");
                }
            }
        }
        self.present();
        self.drain_debug_messages();
        self.frames += 1;
        self.clear_view_depth();
        // the sides are cleared when the next frame starts drawing (`begin_drawing`)
        self.sides_pending = true;
    }

    fn wait_ready(&mut self, timeout: std::time::Duration) -> bool {
        let Some(h) = self.latency_wait else {
            // exclusive fullscreen: the present blocks until the next vertical blank once a
            // frame is queued; start a frame only if that blank comes before the timeout
            if !self.settings.vsync {
                return true;
            }
            let now = std::time::Instant::now();
            let next = match self.last_present {
                Some(t) => {
                    // the first blank after now, counted from the last one seen
                    let mut n = t + self.refresh;
                    while n <= now {
                        n += self.refresh;
                    }
                    n
                }
                None => now + self.refresh,
            };
            return next <= now + timeout;
        };
        if self.ready_taken {
            return true;
        }
        if !self.settings.vsync {
            // nothing to wait for: present takes the slot (at once)
            return true;
        }
        let ms = timeout.as_millis().min(1000) as u32;
        let t = std::time::Instant::now();
        let ok = unsafe { windows::Win32::System::Threading::WaitForSingleObjectEx(h, ms, false) == windows::Win32::Foundation::WAIT_OBJECT_0 };
        if std::env::var_os("SR_PRESENT_LOG").is_some() && self.frames > 1500 && self.frames < 1520 {
            sr_runtime::info!("wait_ready({ms} ms): {ok} after {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        self.ready_taken = ok;
        ok
    }

    fn scene(&mut self, scene: &crate::native::SceneData) -> Result<(), String> {
        if self.native.is_none() {
            self.native = Some(crate::native::NativeRenderer::new(&self.device, &self.ctx)?);
        }
        let s = self.native.as_mut().unwrap().upload(scene)?;
        sr_runtime::info!(
            "native renderer: {} textures in {} arrays ({:.1} MB RGBA8), {} materials in {} batches, {} chunks, {} static + {} mesh triangles, {} vertices, uploaded in {:.1} ms",
            s.textures,
            s.texture_arrays,
            s.texture_bytes as f64 / 1048576.0,
            s.materials,
            s.batches,
            s.chunks,
            s.static_triangles,
            s.mesh_triangles,
            s.vertices,
            s.upload_ms
        );
        Ok(())
    }

    fn view(&mut self, frame: &crate::native::FrameData) -> Result<(), String> {
        if self.native.is_none() || self.scene.is_none() {
            return Ok(());
        }
        self.begin_drawing();
        let (Some(n), Some(s)) = (self.native.as_mut(), self.scene.as_ref()) else { return Ok(()) };
        n.begin_frame(frame)?;
        // at a render scale the view marks the coverage target as it draws (3D layer)
        let cov = s.cov.as_ref().map(|c| &c.0);
        self.pending_3d |= cov.is_some();
        let target = crate::native::Target { rtv: &s.rtv, dsv: &s.dsv, size: (s.width, s.height), game: self.game, ext: self.ext, cov };
        let r = n.draw_view(frame, 0, &target, self.settings.filter);
        n.unbind();
        self.bind_scene();
        r
    }
}

impl Drop for D3dBackend {
    fn drop(&mut self) {
        // a swap chain must not be released while it holds the display
        if self.exclusive {
            unsafe {
                let _ = self.swap.SetFullscreenState(false, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_side_clear_meets_the_picture() {
        let ext = |w, h| crate::display::extension((640, 480), crate::display::Aspect::Auto, (w, h));
        // the 4:3 area centred, h * 4 / 3 wide
        assert_eq!(side_columns(1280, 640, ext(1280, 720)), (160, 1120));
        assert_eq!(side_columns(1920, 640, ext(1920, 1080)), (240, 1680));
        assert_eq!(side_columns(1366, 640, ext(1366, 768)), (171, 1195));
        assert_eq!(side_columns(2560, 640, ext(2560, 1080)), (560, 2000));
        assert_eq!(side_columns(3840, 640, ext(3840, 2160)), (480, 3360));
        // an odd margin (170.5 pixels): the picture's edge at a pixel centre takes the pixel
        assert_eq!(side_columns(1365, 640, ext(1365, 768)), (170, 1194));
    }
}
