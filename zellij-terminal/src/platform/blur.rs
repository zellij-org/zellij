use winit::window::Window;

/// Per-window background blur handle.
///
/// On Wayland, compositor blur protocols tie their effect objects to the
/// `wl_surface` lifecycle, so this handle must be stored alongside the window
/// and dropped before the `Window` itself.
#[derive(Default)]
pub struct WindowBlur {
    inner: platform::Handle,
}

impl WindowBlur {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, window: &Window, blur: bool) {
        if !self.inner.set(window, blur) && blur {
            announce_once(platform::UNSUPPORTED_MESSAGE);
        }
    }
}

fn announce_once(message: &str) {
    use std::sync::Once;
    static ANNOUNCED: Once = Once::new();
    ANNOUNCED.call_once(|| {
        report!("{message}");
    });
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWM_SYSTEMBACKDROP_TYPE,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    pub const UNSUPPORTED_MESSAGE: &str =
        "blur needs the Acrylic backdrop of Windows 11 22H2 or later, so the \
         window stays unblurred";

    #[derive(Default)]
    pub struct Handle;

    pub fn backdrop(blur: bool) -> DWM_SYSTEMBACKDROP_TYPE {
        if blur {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_NONE
        }
    }

    impl Handle {
        pub fn set(&mut self, window: &Window, blur: bool) -> bool {
            window.set_blur(blur);
            let Ok(handle) = window.window_handle() else {
                return false;
            };
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return false;
            };
            let backdrop = backdrop(blur);
            let result = unsafe {
                DwmSetWindowAttribute(
                    handle.hwnd.get() as *mut c_void,
                    DWMWA_SYSTEMBACKDROP_TYPE as u32,
                    &backdrop as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                    std::mem::size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                )
            };
            result >= 0
        }
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
mod platform {
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::wl_compositor::WlCompositor;
    use wayland_client::protocol::wl_region::WlRegion;
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
    use wayland_protocols::ext::background_effect::v1::client::{
        ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
        ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
    };
    use wayland_protocols_plasma::blur::client::{
        org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager,
    };
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    use winit::window::Window;

    pub const UNSUPPORTED_MESSAGE: &str =
        "blur is not supported by this Wayland compositor, so the window stays unblurred";

    /// Surface-local extent large enough to cover any window while staying far
    /// below `i32::MAX` so compositor coordinate transforms and HiDPI scaling
    /// cannot overflow 32-bit integers. The compositor clips the blur region
    /// to the actual surface size.
    const FULL_SURFACE_EXTENT: i32 = 1 << 20;

    #[derive(Default)]
    pub struct Handle {
        wayland: Option<WaylandBlur>,
        /// Probed once per window intentionally: avoids repeating a Wayland
        /// registry roundtrip on every settings reload when the compositor
        /// advertises no blur protocol.
        tried: bool,
    }

    pub(super) fn is_wayland_display(handle: RawDisplayHandle) -> bool {
        matches!(handle, RawDisplayHandle::Wayland(_))
    }

    impl Handle {
        pub fn set(&mut self, window: &Window, blur: bool) -> bool {
            let is_wayland = window
                .display_handle()
                .ok()
                .map(|handle| is_wayland_display(handle.as_raw()))
                .unwrap_or(false);
            if !is_wayland {
                // Non-Wayland Unix sessions (e.g. X11 under KWin) are handled
                // by winit directly; defer to it without reporting unsupported.
                window.set_blur(blur);
                return true;
            }

            // On Wayland we intentionally skip `window.set_blur(blur)` so that
            // if a future `winit` release implements Wayland blur via
            // `ext-background-effect-v1`, it cannot create a second effect
            // object on the same `wl_surface` (`background_effect_exists`).
            if !blur && self.wayland.is_none() {
                return true;
            }
            if self.wayland.is_none() && !self.tried {
                self.tried = true;
                self.wayland = WaylandBlur::for_window(window);
            }
            match self.wayland.as_mut() {
                Some(wayland) => wayland.apply(blur),
                None => !blur,
            }
        }
    }

    #[derive(Default)]
    struct State {
        blur_supported: bool,
    }

    enum Protocol {
        ExtBackgroundEffect {
            manager: ExtBackgroundEffectManagerV1,
            compositor: WlCompositor,
            effect: ExtBackgroundEffectSurfaceV1,
        },
        KdeBlur {
            manager: OrgKdeKwinBlurManager,
            active: Option<OrgKdeKwinBlur>,
        },
    }

    struct WaylandBlur {
        connection: Connection,
        queue: EventQueue<State>,
        state: State,
        qh: QueueHandle<State>,
        surface: WlSurface,
        protocol: Protocol,
    }

    pub(super) fn blur_capability_supported(flags: WEnum<Capability>) -> bool {
        matches!(flags, WEnum::Value(caps) if caps.contains(Capability::Blur))
    }

    impl WaylandBlur {
        fn for_window(window: &Window) -> Option<Self> {
            let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
                return None;
            };
            let RawWindowHandle::Wayland(window_handle) = window.window_handle().ok()?.as_raw()
            else {
                return None;
            };
            // SAFETY: winit keeps the Wayland display and surface alive for at
            // least the lifetime of `window`, and `WindowBlur` is dropped
            // before `window`.
            let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
            let connection = Connection::from_backend(backend);
            let surface_id = unsafe {
                ObjectId::from_ptr(
                    WlSurface::interface(),
                    window_handle.surface.as_ptr().cast(),
                )
            }
            .ok()?;
            let surface = WlSurface::from_id(&connection, surface_id).ok()?;

            let (globals, mut queue) = registry_queue_init::<State>(&connection).ok()?;
            let qh = queue.handle();

            if let (Ok(manager), Ok(compositor)) = (
                globals.bind::<ExtBackgroundEffectManagerV1, _, _>(&qh, 1..=1, ()),
                globals.bind::<WlCompositor, _, _>(&qh, 1..=6, ()),
            ) {
                let mut state = State::default();
                if queue.roundtrip(&mut state).is_ok() && state.blur_supported {
                    let effect = manager.get_background_effect(&surface, &qh, ());
                    return Some(Self {
                        connection,
                        queue,
                        state,
                        qh,
                        surface,
                        protocol: Protocol::ExtBackgroundEffect {
                            manager,
                            compositor,
                            effect,
                        },
                    });
                }
                manager.destroy();
                let _ = connection.flush();
            }

            if let Ok(manager) = globals.bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, ()) {
                return Some(Self {
                    connection,
                    queue,
                    state: State::default(),
                    qh,
                    surface,
                    protocol: Protocol::KdeBlur {
                        manager,
                        active: None,
                    },
                });
            }

            None
        }

        fn apply(&mut self, blur: bool) -> bool {
            // Drain any pending registry or capability events queued on our
            // side queue so they do not accumulate and `state.blur_supported`
            // reflects dynamic compositor capability changes.
            let _ = self.queue.dispatch_pending(&mut self.state);

            match &mut self.protocol {
                Protocol::ExtBackgroundEffect {
                    compositor, effect, ..
                } => {
                    if blur {
                        if !self.state.blur_supported {
                            return false;
                        }
                        let region = compositor.create_region(&self.qh, ());
                        region.add(0, 0, FULL_SURFACE_EXTENT, FULL_SURFACE_EXTENT);
                        effect.set_blur_region(Some(&region));
                        region.destroy();
                    } else {
                        effect.set_blur_region(None);
                    }
                },
                Protocol::KdeBlur { manager, active } => {
                    if blur {
                        if active.is_none() {
                            let handle = manager.create(&self.surface, &self.qh, ());
                            handle.set_region(None);
                            handle.commit();
                            *active = Some(handle);
                        }
                    } else {
                        if let Some(handle) = active.take() {
                            handle.release();
                        }
                        manager.unset(&self.surface);
                    }
                },
            }
            self.surface.commit();
            let _ = self.connection.flush();
            true
        }
    }

    impl Drop for WaylandBlur {
        fn drop(&mut self) {
            match &mut self.protocol {
                Protocol::ExtBackgroundEffect {
                    manager, effect, ..
                } => {
                    effect.destroy();
                    manager.destroy();
                },
                Protocol::KdeBlur { manager, active } => {
                    if let Some(handle) = active.take() {
                        handle.release();
                        manager.unset(&self.surface);
                    }
                },
            }
            self.surface.commit();
            let _ = self.connection.flush();
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlCompositor, ()> for State {
        fn event(
            _: &mut Self,
            _: &WlCompositor,
            _: <WlCompositor as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlRegion, ()> for State {
        fn event(
            _: &mut Self,
            _: &WlRegion,
            _: <WlRegion as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ExtBackgroundEffectManagerV1, ()> for State {
        fn event(
            state: &mut Self,
            _: &ExtBackgroundEffectManagerV1,
            event: ext_background_effect_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
                state.blur_supported = blur_capability_supported(flags);
            }
        }
    }

    impl Dispatch<ExtBackgroundEffectSurfaceV1, ()> for State {
        fn event(
            _: &mut Self,
            _: &ExtBackgroundEffectSurfaceV1,
            _: <ExtBackgroundEffectSurfaceV1 as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<OrgKdeKwinBlurManager, ()> for State {
        fn event(
            _: &mut Self,
            _: &OrgKdeKwinBlurManager,
            _: <OrgKdeKwinBlurManager as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<OrgKdeKwinBlur, ()> for State {
        fn event(
            _: &mut Self,
            _: &OrgKdeKwinBlur,
            _: <OrgKdeKwinBlur as Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
}

#[cfg(not(any(
    windows,
    all(unix, not(target_os = "macos"), not(target_os = "android"))
)))]
mod platform {
    use winit::window::Window;

    pub const UNSUPPORTED_MESSAGE: &str = "";

    #[derive(Default)]
    pub struct Handle;

    impl Handle {
        pub fn set(&mut self, window: &Window, blur: bool) -> bool {
            window.set_blur(blur);
            true
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::platform::backdrop;
    use windows_sys::Win32::Graphics::Dwm::{DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW};

    #[test]
    fn blur_asks_for_the_acrylic_backdrop_and_no_blur_takes_it_away() {
        assert_eq!(
            backdrop(true),
            DWMSBT_TRANSIENTWINDOW,
            "the transient-window backdrop is the Acrylic one, the one that blurs what is behind"
        );
        assert_eq!(backdrop(false), DWMSBT_NONE);
    }
}

#[cfg(all(test, unix, not(target_os = "macos"), not(target_os = "android")))]
mod wayland_tests {
    use std::ptr::NonNull;

    use super::platform::{blur_capability_supported, is_wayland_display};
    use wayland_client::WEnum;
    use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::Capability;
    use winit::raw_window_handle::{RawDisplayHandle, WaylandDisplayHandle, XlibDisplayHandle};

    #[test]
    fn ext_background_effect_capabilities_require_the_blur_flag() {
        assert!(blur_capability_supported(WEnum::Value(Capability::Blur)));
        assert!(!blur_capability_supported(
            WEnum::Value(Capability::empty())
        ));
        assert!(!blur_capability_supported(WEnum::Unknown(0)));
    }

    #[test]
    fn only_wayland_display_handles_take_the_wayland_blur_path() {
        let mut dummy = 0u8;
        let wayland =
            RawDisplayHandle::Wayland(WaylandDisplayHandle::new(NonNull::from(&mut dummy).cast()));
        let xlib = RawDisplayHandle::Xlib(XlibDisplayHandle::new(None, 0));
        assert!(is_wayland_display(wayland));
        assert!(!is_wayland_display(xlib));
    }
}
