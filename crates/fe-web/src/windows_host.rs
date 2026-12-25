//! Windows host for the built-in web engine.
//!
//! `run_web_wallpaper` runs on the calling thread. It loads the wallpaper with
//! [`WebEngine`], pumps Win32 messages, forwards cursor input and the audio
//! spectrum, and presents rendered frames with wgpu on the host window.

use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::path::Path;
use std::time::{Duration, Instant};

use fe_audio::AudioBus;
use fe_core::PlaybackControl;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use serde_json::json;
use tiny_skia::Pixmap;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClientRect, GetCursorPos, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

use crate::crop::{crop_pixmap, is_full_frame};
use crate::engine::WebEngine;
use crate::present::{PresentError, Presenter};
use crate::{WebError, WebOptions};

const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_QUIT: u32 = 0x0012;

fn query_client_size(hwnd: isize, fallback: (u32, u32)) -> (u32, u32) {
    if hwnd == 0 {
        return fallback;
    }
    let mut rect = RECT::default();
    let ok = unsafe { GetClientRect(HWND(hwnd as *mut c_void), &mut rect).is_ok() };
    if ok {
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        if width > 0 && height > 0 {
            return (width, height);
        }
    }
    fallback
}

fn create_presenter(hwnd: isize, fallback_size: (u32, u32)) -> Result<Presenter, PresentError> {
    let nonzero = NonZeroIsize::new(hwnd)
        .ok_or_else(|| PresentError::Surface("invalid host window handle".to_string()))?;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..Default::default()
    });
    let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
            raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(nonzero)),
        })
    }
    .map_err(|err| PresentError::Surface(err.to_string()))?;

    let size = query_client_size(hwnd, fallback_size);
    let options = |power: wgpu::PowerPreference, fallback: bool| wgpu::RequestAdapterOptions {
        power_preference: power,
        compatible_surface: Some(&surface),
        force_fallback_adapter: fallback,
    };
    let adapter = pollster::block_on(
        instance.request_adapter(&options(wgpu::PowerPreference::HighPerformance, false)),
    )
    .or_else(|| {
        pollster::block_on(instance.request_adapter(&options(wgpu::PowerPreference::LowPower, false)))
    })
    .or_else(|| {
        pollster::block_on(instance.request_adapter(&options(wgpu::PowerPreference::LowPower, true)))
    })
    .ok_or_else(|| {
        PresentError::Gpu("no DX12 adapter can present to the desktop host window".to_string())
    })?;

    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("rustpaper-web-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        },
        None,
    ))
    .map_err(|err| PresentError::Gpu(format!("GPU device request failed: {err}")))?;

    Presenter::new(surface, &adapter, device, queue, size.0, size.1)
}

/// Pumps Win32 messages for the host thread.
///
/// Returns the accumulated wheel delta (in Windows wheel units, positive =
/// away from the user) and `true` when a `WM_QUIT` message asked the thread to
/// stop. This must run on the thread that owns the host window on every loop
/// iteration, including while paused, so the window never stops responding.
fn pump_messages() -> (f32, bool) {
    let mut msg = MSG::default();
    let mut wheel = 0f32;
    let mut quit = false;
    // SAFETY: standard Win32 message pump on the thread that owns the window.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                quit = true;
                break;
            }
            if msg.message == WM_MOUSEWHEEL {
                let delta = ((msg.wParam.0 >> 16) & 0xFFFF) as u16 as i16;
                wheel += delta as f32 / 120.0 * 100.0;
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    (wheel.clamp(-2000.0, 2000.0), quit)
}

/// Cursor position in host-window client pixels, or `None` when the cursor is
/// outside the client area.
fn cursor_in_client(hwnd: isize, client: (u32, u32)) -> Option<(f64, f64)> {
    let mut pt = POINT::default();
    // SAFETY: valid out-pointer; the HWND is owned by the host thread.
    unsafe {
        GetCursorPos(&mut pt).ok()?;
        let _ = ScreenToClient(HWND(hwnd as *mut c_void), &mut pt);
    }
    if pt.x < 0 || pt.y < 0 || pt.x as u32 >= client.0 || pt.y as u32 >= client.1 {
        return None;
    }
    Some((pt.x as f64, pt.y as f64))
}

fn pressed(vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    // SAFETY: GetAsyncKeyState has no preconditions.
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

/// Uploads a rendered frame and presents it, recovering from a lost surface.
///
/// The frame may be smaller than the swap chain when span mode cropped the
/// page to this monitor's slice; the texture keeps the frame size while the
/// surface stays at the host-window size, and the presenter's cover-fit shader
/// scales the slice to fill the monitor.
fn present_pixmap(presenter: &mut Presenter, hwnd: isize, frame: &Pixmap) -> Result<(), WebError> {
    let (w, h) = (frame.width(), frame.height());
    presenter
        .set_texture(w, h, frame.data())
        .map_err(WebError::from)?;
    for _ in 0..4 {
        match presenter.render([0.0, 0.0, 0.0, 1.0]) {
            Ok(()) => return Ok(()),
            Err(wgpu::SurfaceError::Lost) | Err(wgpu::SurfaceError::Outdated) => {
                let size = query_client_size(hwnd, presenter.size());
                presenter.reconfigure(size.0, size.1);
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(()),
            Err(wgpu::SurfaceError::OutOfMemory) => {
                return Err(WebError::Render(
                    "presentation surface ran out of memory".to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn mouse_payload(x: f64, y: f64, button: u32, buttons: u32, detail: u32) -> String {
    json!({
        "x": x, "y": y,
        "clientX": x, "clientY": y,
        "pageX": x, "pageY": y,
        "button": button,
        "buttons": buttons,
        "detail": detail,
        "pointerId": 1,
        "pointerType": "mouse",
    })
    .to_string()
}

pub(crate) fn run(
    hwnd: isize,
    folder: &Path,
    entry_file: &Path,
    control: PlaybackControl,
    audio: Option<AudioBus>,
    options: WebOptions,
) -> Result<(), WebError> {
    if hwnd == 0 {
        return Err(WebError::InvalidEntry("host window handle is null".into()));
    }
    let initial = query_client_size(hwnd, (1280, 720));
    let mut engine = WebEngine::new(folder, entry_file, &options, initial)?;
    let mut last_reduced_motion = control.reduced_motion();
    engine.set_reduced_motion(last_reduced_motion);
    let mut presenter = create_presenter(hwnd, initial).map_err(WebError::from)?;
    log::info!(
        "web wallpaper started (built-in engine): {} ({}x{})",
        engine.title(),
        initial.0,
        initial.1
    );

    let start = Instant::now();
    let mut next_audio = Instant::now();
    let mut previous_audio = [f32::NAN; fe_audio::SPECTRUM_BINS];
    let mut was_paused = false;
    let mut dirty = true;
    let mut last_fps_cap = control.fps_cap().clamp(1, 240);
    let mut audio_interval = Duration::from_secs_f64(1.0 / last_fps_cap.min(60) as f64);
    // A page that starts while paused still renders and presents one frame, so
    // the monitor never stays blank while the frozen frame waits.
    let mut painted_once = false;
    let mut mouse: Option<(f64, f64)> = None;
    let mut buttons_down: u32 = 0;
    let mut last_click: Option<Instant> = None;

    while !control.is_stopped() {
        // Always pump first, even while paused: the window must stay
        // responsive and a WM_QUIT (window closing) must end the loop.
        let (wheel, quit) = pump_messages();
        if quit {
            log::info!("web wallpaper host window is closing");
            break;
        }

        let fps_cap = control.fps_cap().clamp(1, 240);
        if fps_cap != last_fps_cap {
            last_fps_cap = fps_cap;
            audio_interval = Duration::from_secs_f64(1.0 / fps_cap.min(60) as f64);
            engine.host_event("generalProps", &json!({ "fps": fps_cap }).to_string());
        }
        let reduced_motion = control.reduced_motion();
        if reduced_motion != last_reduced_motion {
            last_reduced_motion = reduced_motion;
            engine.set_reduced_motion(reduced_motion);
            dirty = true;
        }

        if control.is_paused() && painted_once {
            if !was_paused {
                was_paused = true;
                log::debug!("fe-web: web wallpaper paused (frame frozen)");
            }
            // Keep pumping during the pause with short sleeps so resume and
            // stop requests are honoured quickly.
            for _ in 0..3 {
                std::thread::sleep(Duration::from_millis(10));
                let (_, quit) = pump_messages();
                if quit || control.is_stopped() {
                    break;
                }
            }
            continue;
        }
        if was_paused {
            was_paused = false;
            next_audio = Instant::now();
            dirty = true;
        }

        let frame_started = Instant::now();

        // Keep the engine viewport and presenter in sync with the host window.
        let window_size = query_client_size(hwnd, presenter.size());
        if window_size != engine.viewport() {
            engine.set_viewport(window_size.0, window_size.1);
            dirty = true;
        }

        // Audio spectrum.
        let now = Instant::now();
        if options.audio_enabled && now >= next_audio {
            if let Some(bus) = &audio {
                let spectrum = bus.snapshot();
                if spectrum != previous_audio {
                    engine.push_audio(&spectrum);
                    previous_audio = spectrum;
                }
            }
            next_audio = now + audio_interval;
        }

        // Cursor movement.
        let pos = cursor_in_client(hwnd, window_size);
        match (pos, mouse) {
            (Some((x, y)), prev) => {
                if prev != Some((x, y)) {
                    let payload = mouse_payload(x, y, 0, buttons_down, 0);
                    engine.host_event("pointermove", &payload);
                    engine.host_event("mousemove", &payload);
                    mouse = Some((x, y));
                }
            }
            (None, Some(_)) => {
                mouse = None;
                engine.host_event("mouseleave", "{}");
            }
            _ => {}
        }

        // Mouse buttons.
        let mut mask = 0u32;
        if pressed(VK_LBUTTON) {
            mask |= 1;
        }
        if pressed(VK_RBUTTON) {
            mask |= 2;
        }
        if pressed(VK_MBUTTON) {
            mask |= 4;
        }
        if mask != buttons_down {
            let changed = mask ^ buttons_down;
            let (x, y) = mouse.unwrap_or((-1.0, -1.0));
            let mut idx = 0u32;
            for bit in [1u32, 2, 4] {
                if changed & bit != 0 {
                    let down = mask & bit != 0;
                    let name = if down { "mousedown" } else { "mouseup" };
                    engine.host_event(name, &mouse_payload(x, y, idx, mask, 1));
                    if down {
                        if bit == 2 {
                            engine.host_event("contextmenu", &mouse_payload(x, y, 2, mask, 1));
                        }
                    } else if bit == 1 {
                        engine.host_event("click", &mouse_payload(x, y, 0, mask, 1));
                        let now2 = Instant::now();
                        if let Some(t) = last_click {
                            if now2.duration_since(t) < Duration::from_millis(450) {
                                engine.host_event("dblclick", &mouse_payload(x, y, 0, mask, 2));
                                last_click = None;
                            } else {
                                last_click = Some(now2);
                            }
                        } else {
                            last_click = Some(now2);
                        }
                    }
                }
                idx += 1;
            }
            buttons_down = mask;
        }

        // Wheel events.
        if wheel != 0.0 {
            let (x, y) = mouse.unwrap_or((-1.0, -1.0));
            let payload = json!({
                "x": x, "y": y, "clientX": x, "clientY": y,
                "deltaX": 0.0, "deltaY": -wheel, "deltaZ": 0.0,
            })
            .to_string();
            engine.host_event("wheel", &payload);
        }

        // Run timers and animation frames, then repaint when needed.
        let t_ms = start.elapsed().as_secs_f64() * 1000.0;
        let outcome = engine.frame(t_ms);
        let repaint = engine.take_repaint();
        if outcome.raf || outcome.css_animating || repaint || dirty {
            let pixmap = engine.render();
            let client = query_client_size(hwnd, (pixmap.width(), pixmap.height()));
            if presenter.size() != client || engine.viewport() != client {
                // The surface and the engine viewport disagreed with the
                // client area (for example a resize raced this frame).
                // Reconfigure both and render a matching frame on the next pass.
                presenter.reconfigure(client.0, client.1);
                engine.set_viewport(client.0, client.1);
                dirty = true;
            } else {
                // Span mode: each monitor shows its slice of the virtual
                // desktop, cropped exactly like the video and scene presenters.
                let source_rect = control.source_rect();
                if is_full_frame(source_rect) {
                    present_pixmap(&mut presenter, hwnd, &pixmap)?;
                } else {
                    let cropped = crop_pixmap(&pixmap, source_rect);
                    present_pixmap(&mut presenter, hwnd, &cropped)?;
                }
                dirty = false;
                painted_once = true;
            }
        }

        // Frame pacing: run at the fps cap while animating, poll gently when idle.
        let elapsed = frame_started.elapsed();
        let budget = if outcome.raf || outcome.css_animating {
            Duration::from_secs_f64(1.0 / fps_cap as f64)
        } else {
            Duration::from_millis(8)
        };
        if elapsed < budget {
            std::thread::sleep(budget - elapsed);
        }
    }

    log::info!("web wallpaper stopping");
    Ok(())
}
