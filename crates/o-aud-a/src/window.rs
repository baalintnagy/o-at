//! The editor window: an egui window inside the host's that the host resizes by its own
//! window frame, and the analyzer by its resize corner and FULL SCREEN.
//!
//! This follows `nih_plug_egui`'s editor, which keeps its resize request private and has
//! no way to follow the host. Hosts resize the editor through `Editor::set_size`, which
//! the vendored `nih_plug` adds. Both directions end in the next frame, on the thread
//! that owns the window: a size requested here is applied once the host accepts it, and a
//! size set by the host always wins.
//!
//! FULL SCREEN takes over the host's plugin window: it removes the window's frame, covers
//! the monitor and sizes the editor to match. RESTORE puts frame, place and size back.
//! This works on Windows; elsewhere the button does nothing.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use baseview::gl::GlConfig;
use baseview::{PhySize, Size, WindowHandle, WindowOpenOptions, WindowScalePolicy};
use egui::{Context, Vec2, ViewportCommand};
use egui_baseview::{EguiWindow, GraphicsConfig};
use nih_plug::params::persist::PersistentField;
use nih_plug::prelude::{Editor, GuiContext, ParentWindowHandle};
use raw_window_handle::{
    AppKitWindowHandle, HasRawWindowHandle, RawWindowHandle, Win32WindowHandle, XcbWindowHandle,
};
use serde::{Deserialize, Serialize};

/// The stored part of the window state, in the format `nih_plug_egui` used, so sessions
/// keep their editor size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredWindow {
    /// Logical size in pixels.
    pub size: (u32, u32),
}

/// Full-screen state: the editor size and host window to restore.
#[derive(Debug)]
struct FullScreen {
    size: (u32, u32),
    host: screen::Saved,
}

/// Editor size, resize requests and full screen.
#[derive(Debug)]
pub struct WindowState {
    size: Mutex<(u32, u32)>,
    /// A size to ask the host for.
    requested: Mutex<Option<(u32, u32)>>,
    /// A size the host set, to apply with the next frame.
    set_by_host: Mutex<Option<(u32, u32)>>,
    /// The bits of the size of a logical pixel in the units the host uses, as `f32`: 1,
    /// or the display's scale when the host never announced one and so sees physical
    /// pixels.
    host_units: AtomicU32,
    full: Mutex<Option<FullScreen>>,
    /// A full-screen change to make on the GUI thread: `true` enters, `false` leaves.
    pending: Mutex<Option<bool>>,
    min_size: (u32, u32),
    open: AtomicBool,
    /// The host's parent window, as a native handle, while open.
    parent: AtomicUsize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `size` times `factor`, rounded to whole pixels.
fn scaled((width, height): (u32, u32), factor: f32) -> (u32, u32) {
    (
        (width as f32 * factor).round() as u32,
        (height as f32 * factor).round() as u32,
    )
}

impl WindowState {
    pub fn new(size: (u32, u32), min_size: (u32, u32)) -> Arc<Self> {
        Arc::new(Self {
            size: Mutex::new(size),
            requested: Mutex::new(None),
            set_by_host: Mutex::new(None),
            host_units: AtomicU32::new(1.0_f32.to_bits()),
            full: Mutex::new(None),
            pending: Mutex::new(None),
            min_size,
            open: AtomicBool::new(false),
            parent: AtomicUsize::new(0),
        })
    }

    /// The current logical size, or the coming one while a change is pending.
    pub fn size(&self) -> (u32, u32) {
        let requested = *lock(&self.requested);
        let set_by_host = *lock(&self.set_by_host);
        requested
            .or(set_by_host)
            .unwrap_or_else(|| *lock(&self.size))
    }

    /// `size`, or the minimum where it is smaller.
    fn at_least_minimum(&self, (width, height): (u32, u32)) -> (u32, u32) {
        (width.max(self.min_size.0), height.max(self.min_size.1))
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    /// Asks for a new logical size, at least the minimum size.
    pub fn request(&self, size: (u32, u32)) {
        let size = self.at_least_minimum(size);
        if size != self.size() {
            *lock(&self.requested) = Some(size);
        }
    }

    /// Follows a logical size the host set, which replaces a pending request. Hosts call
    /// this while a request or full screen is under way, so it only stores the size.
    fn follow_host(&self, size: (u32, u32)) {
        let size = self.at_least_minimum(size);
        *lock(&self.requested) = None;
        if self.is_open() {
            *lock(&self.set_by_host) = Some(size);
        } else {
            *lock(&self.size) = size;
        }
    }

    /// Makes the pending size changes, asking the host for a requested one with
    /// `ask_host`. Returns the new logical size if it changed.
    fn apply_size(&self, ask_host: impl FnOnce() -> bool) -> Option<(u32, u32)> {
        // The host asks the editor for its size while handling the request, so the request
        // stays pending until it returns, unless the host sets another size meanwhile.
        let accepted = lock(&self.requested).is_some() && ask_host();
        let requested = lock(&self.requested).take().filter(|_| accepted);
        let set_by_host = lock(&self.set_by_host).take();
        let new_size = set_by_host.or(requested)?;
        let mut size = lock(&self.size);
        if *size == new_size {
            return None;
        }
        *size = new_size;
        Some(new_size)
    }

    fn host_units(&self) -> f32 {
        f32::from_bits(self.host_units.load(Ordering::Relaxed))
    }

    /// Sets the size of a logical pixel in the host's units. When it changed, the host
    /// knows the editor by a wrong size, so this asks for the current one again.
    fn set_host_units(&self, units: f32) {
        if units > 0.0 && units != self.host_units() {
            self.host_units.store(units.to_bits(), Ordering::Relaxed);
            let size = self.size();
            lock(&self.requested).get_or_insert(size);
        }
    }

    /// Drops every pending change, when the editor opens or closes.
    fn clear_pending(&self) {
        *lock(&self.requested) = None;
        *lock(&self.set_by_host) = None;
        *lock(&self.pending) = None;
    }

    pub fn is_full_screen(&self) -> bool {
        lock(&self.full).is_some()
    }

    /// Whether full screen is possible here.
    pub fn can_full_screen(&self) -> bool {
        screen::SUPPORTED
    }

    /// Enters or leaves full screen with the next frame.
    pub fn toggle_full_screen(&self) {
        *lock(&self.pending) = Some(!self.is_full_screen());
    }

    /// Makes a pending full-screen change. Runs on the GUI thread.
    fn apply_full_screen(&self, pixels_per_point: f32) {
        let Some(enter) = lock(&self.pending).take() else {
            return;
        };
        if enter && !self.is_full_screen() {
            let previous = *lock(&self.size);
            let Some((host, (width, height))) = screen::enter(self.parent.load(Ordering::Relaxed))
            else {
                return;
            };
            *lock(&self.full) = Some(FullScreen {
                size: previous,
                host,
            });
            let scale = pixels_per_point.max(0.5);
            self.request((
                (width as f32 / scale).round() as u32,
                (height as f32 / scale).round() as u32,
            ));
        } else if !enter {
            self.leave_full_screen();
        }
    }

    /// Restores the host window and the earlier editor size.
    fn leave_full_screen(&self) {
        if let Some(full) = lock(&self.full).take() {
            screen::leave(&full.host);
            self.request(full.size);
        }
    }

    /// Keeps the host window covering the monitor, also after the host resized it.
    fn keep_covering(&self) {
        if let Some(full) = &*lock(&self.full) {
            screen::cover(&full.host);
        }
    }
}

impl<'a> PersistentField<'a, StoredWindow> for Arc<WindowState> {
    fn set(&self, new_value: StoredWindow) {
        *lock(&self.size) = new_value.size;
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&StoredWindow) -> R,
    {
        // Store the size to restore, not the full-screen one.
        let size = lock(&self.full)
            .as_ref()
            .map_or_else(|| *lock(&self.size), |full| full.size);
        f(&StoredWindow { size })
    }
}

#[cfg(windows)]
mod screen {
    use std::mem::{size_of, zeroed};

    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GWL_STYLE, GetAncestor, GetWindowLongPtrW, GetWindowRect, HWND_TOP, IsWindow,
        SWP_FRAMECHANGED, SWP_NOOWNERZORDER, SetWindowLongPtrW, SetWindowPos, WS_CAPTION,
        WS_THICKFRAME,
    };

    pub const SUPPORTED: bool = true;

    /// The host's top-level window as it was before full screen, and the monitor it
    /// covers.
    #[derive(Debug)]
    pub struct Saved {
        window: usize,
        style: isize,
        rect: (i32, i32, i32, i32),
        monitor: (i32, i32, i32, i32),
    }

    /// Physical pixels per logical pixel in the window `parent`, for hosts that do not
    /// announce a scale. baseview finds it too, but never tells the editor about it.
    pub fn scale(parent: usize) -> Option<f32> {
        // SAFETY: The system checks the handle and returns 0 if it is not a window.
        let dpi = unsafe { GetDpiForWindow(parent as HWND) };
        (dpi > 0).then_some(dpi as f32 / 96.0)
    }

    /// Takes the top-level window around `parent` full screen. Returns what to restore
    /// and the monitor's size in physical pixels.
    pub fn enter(parent: usize) -> Option<(Saved, (i32, i32))> {
        if parent == 0 {
            return None;
        }
        // SAFETY: The handles come from the host or the system and are only passed back
        // to the system, which checks them; the structures are plain and initialized.
        unsafe {
            let window = GetAncestor(parent as HWND, GA_ROOT);
            if window.is_null() || IsWindow(window) == 0 {
                return None;
            }
            let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
            if monitor.is_null() {
                return None;
            }
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return None;
            }
            let mut rect: RECT = zeroed();
            GetWindowRect(window, &mut rect);
            let style = GetWindowLongPtrW(window, GWL_STYLE);
            let area = info.rcMonitor;
            let saved = Saved {
                window: window as usize,
                style,
                rect: (rect.left, rect.top, rect.right, rect.bottom),
                monitor: (area.left, area.top, area.right, area.bottom),
            };
            SetWindowLongPtrW(
                window,
                GWL_STYLE,
                style & !((WS_CAPTION | WS_THICKFRAME) as isize),
            );
            cover(&saved);
            Some((saved, (area.right - area.left, area.bottom - area.top)))
        }
    }

    /// Places the window over the whole monitor, if it is anywhere else.
    pub fn cover(saved: &Saved) {
        let (left, top, right, bottom) = saved.monitor;
        // SAFETY: As in `enter`.
        let current = unsafe {
            let mut rect: RECT = zeroed();
            GetWindowRect(saved.window as HWND, &mut rect);
            (rect.left, rect.top, rect.right, rect.bottom)
        };
        if current != saved.monitor {
            place(saved.window, (left, top, right - left, bottom - top));
        }
    }

    /// Restores the window's frame, place and size.
    pub fn leave(saved: &Saved) {
        let window = saved.window as HWND;
        // SAFETY: As in `enter`; a window closed meanwhile fails the check.
        unsafe {
            if IsWindow(window) == 0 {
                return;
            }
            SetWindowLongPtrW(window, GWL_STYLE, saved.style);
        }
        let (left, top, right, bottom) = saved.rect;
        place(saved.window, (left, top, right - left, bottom - top));
    }

    fn place(window: usize, (x, y, width, height): (i32, i32, i32, i32)) {
        // SAFETY: As in `enter`.
        unsafe {
            let window = window as HWND;
            if IsWindow(window) != 0 {
                SetWindowPos(
                    window,
                    HWND_TOP,
                    x,
                    y,
                    width,
                    height,
                    SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
                );
            }
        }
    }
}

#[cfg(not(windows))]
mod screen {
    pub const SUPPORTED: bool = false;

    /// Nothing to restore on other platforms.
    #[derive(Debug)]
    pub struct Saved;

    /// baseview reports the system's scale here.
    pub fn scale(_parent: usize) -> Option<f32> {
        None
    }

    pub fn enter(_parent: usize) -> Option<(Saved, (i32, i32))> {
        None
    }

    pub fn cover(_saved: &Saved) {}

    pub fn leave(_saved: &Saved) {}
}

/// Adapts NIH-plug's parent handle to the `raw-window-handle` version baseview uses.
struct ParentAdapter(ParentWindowHandle);

// SAFETY: The handles are the host's, valid while the editor is open.
unsafe impl HasRawWindowHandle for ParentAdapter {
    fn raw_window_handle(&self) -> RawWindowHandle {
        match self.0 {
            ParentWindowHandle::X11Window(window) => {
                let mut handle = XcbWindowHandle::empty();
                handle.window = window;
                RawWindowHandle::Xcb(handle)
            }
            ParentWindowHandle::AppKitNsView(ns_view) => {
                let mut handle = AppKitWindowHandle::empty();
                handle.ns_view = ns_view;
                RawWindowHandle::AppKit(handle)
            }
            ParentWindowHandle::Win32Hwnd(hwnd) => {
                let mut handle = Win32WindowHandle::empty();
                handle.hwnd = hwnd;
                RawWindowHandle::Win32(handle)
            }
        }
    }
}

/// Draws one frame; called with the egui context.
pub type DrawFn = dyn Fn(&Context) + Send + Sync;

/// An NIH-plug editor that opens an egui window and handles resize requests.
pub struct EguiEditor {
    window: Arc<WindowState>,
    title: &'static str,
    setup: Arc<dyn Fn(&Context) + Send + Sync>,
    draw: Arc<DrawFn>,
    /// The host's scale factor, if it set one.
    scale: Mutex<Option<f32>>,
}

impl EguiEditor {
    pub fn new(
        window: Arc<WindowState>,
        title: &'static str,
        setup: impl Fn(&Context) + Send + Sync + 'static,
        draw: impl Fn(&Context) + Send + Sync + 'static,
    ) -> Self {
        Self {
            window,
            title,
            setup: Arc::new(setup),
            draw: Arc::new(draw),
            scale: Mutex::new(None),
        }
    }
}

/// Keeps the window open; dropping it closes the window.
struct Handle {
    window: Arc<WindowState>,
    handle: WindowHandle,
}

// SAFETY: The window handle holds raw pointers that are only used by the host's GUI
// thread, which also drops the editor handle.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // The host may keep its window for the next editor: give it its frame back.
        if let Some(full) = lock(&self.window.full).take() {
            screen::leave(&full.host);
            *lock(&self.window.size) = full.size;
        }
        self.window.clear_pending();
        self.window.open.store(false, Ordering::Release);
        self.window.parent.store(0, Ordering::Relaxed);
        self.handle.close();
    }
}

impl Editor for EguiEditor {
    fn spawn(
        &self,
        parent: ParentWindowHandle,
        context: Arc<dyn GuiContext>,
    ) -> Box<dyn Any + Send> {
        let native = match parent {
            ParentWindowHandle::Win32Hwnd(hwnd) => hwnd as usize,
            _ => 0,
        };
        self.window.parent.store(native, Ordering::Relaxed);
        self.window.clear_pending();
        let (width, height) = *lock(&self.window.size);
        let announced_scale = *lock(&self.scale);
        let scale = announced_scale.or_else(|| screen::scale(native));
        // macOS hosts use logical pixels.
        let physical_host = announced_scale.is_none() && !cfg!(target_os = "macos");
        if physical_host && let Some(scale) = scale {
            self.window.set_host_units(scale);
        }
        let setup = Arc::clone(&self.setup);
        let draw = Arc::clone(&self.draw);
        let window = Arc::clone(&self.window);
        let handle = EguiWindow::open_parented(
            &ParentAdapter(parent),
            WindowOpenOptions {
                title: String::from(self.title),
                size: Size::new(f64::from(width), f64::from(height)),
                scale: scale.map_or(WindowScalePolicy::SystemScaleFactor, |factor| {
                    WindowScalePolicy::ScaleFactor(f64::from(factor))
                }),
                gl_config: Some(GlConfig {
                    version: (3, 2),
                    red_bits: 8,
                    blue_bits: 8,
                    green_bits: 8,
                    alpha_bits: 8,
                    depth_bits: 24,
                    stencil_bits: 8,
                    samples: None,
                    srgb: true,
                    double_buffer: true,
                    vsync: true,
                    ..GlConfig::default()
                }),
            },
            GraphicsConfig::default(),
            (),
            move |context, _queue, _state| setup(context),
            move |egui_context, queue, _state| {
                let pixels_per_point = egui_context
                    .input(|input| input.viewport().native_pixels_per_point)
                    .unwrap_or(1.0);
                window.set_host_units(if physical_host { pixels_per_point } else { 1.0 });
                window.apply_full_screen(pixels_per_point);
                if let Some((width, height)) = window.apply_size(|| context.request_resize()) {
                    let size = Vec2::new(width as f32, height as f32);
                    let physical = size * pixels_per_point;
                    queue.resize(PhySize::new(
                        physical.x.round() as u32,
                        physical.y.round() as u32,
                    ));
                    egui_context.send_viewport_cmd(ViewportCommand::InnerSize(size));
                }
                // Hosts may resize their window later, and add their frame back.
                window.keep_covering();
                egui_context.request_repaint();
                draw(egui_context);
            },
        );
        self.window.open.store(true, Ordering::Release);
        Box::new(Handle {
            window: Arc::clone(&self.window),
            handle,
        })
    }

    fn size(&self) -> (u32, u32) {
        scaled(self.window.size(), self.window.host_units())
    }

    fn can_resize(&self) -> bool {
        true
    }

    fn constrain_size(&self, size: (u32, u32)) -> (u32, u32) {
        let units = self.window.host_units();
        let size = self.window.at_least_minimum(scaled(size, units.recip()));
        scaled(size, units)
    }

    fn set_size(&self, size: (u32, u32)) {
        let units = self.window.host_units();
        self.window.follow_host(scaled(size, units.recip()));
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        // The scale cannot change while the window is open.
        if self.window.is_open() {
            return false;
        }
        *lock(&self.scale) = Some(factor);
        true
    }

    fn param_value_changed(&self, _id: &str, _normalized_value: f32) {}

    fn param_modulation_changed(&self, _id: &str, _modulation_offset: f32) {}

    fn param_values_changed(&self) {}
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    use nih_plug::params::persist::PersistentField;
    use nih_plug::prelude::Editor;

    use super::{EguiEditor, StoredWindow, WindowState};

    /// An open window of 1 000 × 700 with a minimum of 480 × 360.
    fn open_window() -> Arc<WindowState> {
        let window = WindowState::new((1_000, 700), (480, 360));
        window.open.store(true, Ordering::Release);
        window
    }

    #[test]
    fn requests_need_the_host_and_the_host_wins() {
        let window = open_window();
        window.request((1_100, 720));
        assert_eq!(window.apply_size(|| false), None, "the host declined");
        assert_eq!(window.size(), (1_000, 700));

        window.request((1_100, 720));
        assert_eq!(window.apply_size(|| true), Some((1_100, 720)));

        window.request((1_200, 800));
        let applied = window.apply_size(|| {
            assert_eq!(window.size(), (1_200, 800), "the host asks for the size");
            window.follow_host((1_150, 780));
            true
        });
        assert_eq!(applied, Some((1_150, 780)), "the host chose another size");
        assert_eq!(window.apply_size(|| panic!("nothing to ask")), None);
    }

    #[test]
    fn hosts_resize_down_to_the_minimum() {
        let window = open_window();
        let editor = EguiEditor::new(Arc::clone(&window), "test", |_| {}, |_| {});
        assert!(editor.can_resize());
        assert_eq!(editor.constrain_size((479, 361)), (480, 361));
        assert_eq!(editor.constrain_size((480, 359)), (480, 360));
        editor.set_size((100, 900));
        assert_eq!(editor.size(), (480, 900), "reported before the next frame");
        let applied = window.apply_size(|| panic!("the host already knows"));
        assert_eq!(applied, Some((480, 900)));
        assert_eq!(window.map(|stored| stored.size), (480, 900), "persisted");
    }

    #[test]
    fn hosts_without_a_scale_see_physical_pixels() {
        let window = open_window();
        let editor = EguiEditor::new(Arc::clone(&window), "test", |_| {}, |_| {});
        window.set_host_units(1.5);
        assert_eq!(editor.size(), (1_500, 1_050));
        assert_eq!(
            window.apply_size(|| true),
            None,
            "the host learns the size; the window keeps it"
        );
        assert_eq!(editor.constrain_size((300, 1_200)), (720, 1_200));
        editor.set_size((1_200, 900));
        assert_eq!(window.apply_size(|| false), Some((800, 600)));
    }

    #[test]
    fn requests_respect_the_minimum_and_persist_the_restored_size() {
        let window = WindowState::new((1_000, 700), (900, 600));
        window.request((400, 2_000));
        assert_eq!(
            window.size(),
            (900, 2_000),
            "pending requests report their size"
        );
        window.set(StoredWindow { size: (1_200, 800) });
        let stored = window.map(|stored| *stored);
        assert_eq!(stored.size, (1_200, 800));
        assert_eq!(
            serde_json::to_string(&stored).expect("serializes"),
            r#"{"size":[1200,800]}"#,
            "the format nih_plug_egui stored"
        );
        window.toggle_full_screen();
        window.apply_full_screen(1.0);
        assert!(
            !window.is_full_screen(),
            "no full screen without a host window"
        );
    }
}
