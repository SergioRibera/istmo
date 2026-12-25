//! The permission to take the focus, asked for on behalf of a window.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

type Asked = Pin<Box<dyn Future<Output = Option<ActivationToken>> + Send>>;

/// Where a [`DesktopOpener`](crate::DesktopOpener) asks for the token of
/// each URL it opens: usually the app's window, on its own thread.
#[derive(Clone)]
pub struct ActivationSource(Arc<dyn Fn() -> Asked + Send + Sync>);

impl ActivationSource {
    /// Asks `ask` every time; its `None` opens the URL without a token.
    pub fn new<F>(ask: impl Fn() -> F + Send + Sync + 'static) -> Self
    where
        F: Future<Output = Option<ActivationToken>> + Send + 'static,
    {
        Self(Arc::new(move || Box::pin(ask())))
    }

    pub(crate) async fn token(&self) -> Option<ActivationToken> {
        (self.0)().await
    }
}

impl fmt::Debug for ActivationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivationSource").finish_non_exhaustive()
    }
}

/// A compositor's permission for another app to take the focus: an
/// xdg-activation token, single use and short-lived (seconds).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActivationToken(String);

impl ActivationToken {
    /// A token an app was given, such as the one that comes with a click
    /// on a notification.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The token as `XDG_ACTIVATION_TOKEN` carries it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Asks the compositor for a token on behalf of `window`, which must
    /// have the keyboard or the pointer. `None` where none is needed
    /// (macOS, Windows, X11), when the compositor has no xdg-activation,
    /// and when it refuses.
    ///
    /// Waits for the compositor's answer (a few round trips on the local
    /// socket). Call it on the thread that owns the window, in answer to
    /// a click or a key: the window's connection must stay open meanwhile.
    #[must_use]
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::missing_const_for_fn,
            reason = "it asks the compositor on Linux"
        )
    )]
    pub fn for_window<W>(window: &W) -> Option<Self>
    where
        W: HasWindowHandle + HasDisplayHandle,
    {
        #[cfg(target_os = "linux")]
        {
            wayland::token(window).map(Self)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = window;
            None
        }
    }
}

#[cfg(target_os = "linux")]
mod wayland {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
    use wayland_client::protocol::wl_pointer::{self, WlPointer};
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::protocol::wl_seat::{self, WlSeat};
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle, WEnum, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
        self, XdgActivationTokenV1,
    };
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    /// What the compositor told the queue made for one request.
    #[derive(Default)]
    struct Request {
        keyboard: Option<WlKeyboard>,
        pointer: Option<WlPointer>,
        /// The newest input event: a device bound while the window has
        /// the focus is told so at once, with the serial of that focus.
        serial: Option<u32>,
        token: Option<String>,
    }

    pub(super) fn token<W>(window: &W) -> Option<String>
    where
        W: HasWindowHandle + HasDisplayHandle,
    {
        let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(surface) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        #[expect(
            unsafe_code,
            reason = "the window's connection and surface are only reachable as pointers"
        )]
        // SAFETY: `HasDisplayHandle` and `HasWindowHandle` promise a live
        // `wl_display` and a live `wl_surface` for as long as `window` is
        // borrowed, which outlives this function; the backend made here
        // does not own the display and is dropped before returning.
        let (backend, surface) = unsafe {
            (
                Backend::from_foreign_display(display.display.as_ptr().cast()),
                ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast()),
            )
        };
        request(&Connection::from_backend(backend), surface.ok()?)
            .inspect_err(|error| tracing::debug!(%error, "no activation token"))
            .ok()
            .flatten()
    }

    fn request(
        connection: &Connection,
        surface: ObjectId,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let surface = WlSurface::from_id(connection, surface)?;
        let (globals, mut queue) = registry_queue_init::<Request>(connection)?;
        let handle = queue.handle();
        let activation: XdgActivationV1 = globals.bind(&handle, 1..=1, ())?;
        let seat: WlSeat = globals.bind(&handle, 1..=5, ())?;

        let mut state = Request::default();
        // The seat tells its devices; each device tells its focus.
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;

        if let Some(serial) = state.serial {
            let token = activation.get_activation_token(&handle, ());
            token.set_serial(serial, &seat);
            token.set_surface(&surface);
            token.commit();
            queue.roundtrip(&mut state)?;
            token.destroy();
        }
        activation.destroy();
        // `release` came with version 3 of these objects.
        if let Some(keyboard) = state.keyboard.filter(|keyboard| keyboard.version() >= 3) {
            keyboard.release();
        }
        if let Some(pointer) = state.pointer.filter(|pointer| pointer.version() >= 3) {
            pointer.release();
        }
        if seat.version() >= 5 {
            seat.release();
        }
        connection.flush()?;
        Ok(state.token.filter(|token| !token.is_empty()))
    }

    impl Dispatch<WlRegistry, GlobalListContents> for Request {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: <WlRegistry as wayland_client::Proxy>::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSeat, ()> for Request {
        fn event(
            state: &mut Self,
            seat: &WlSeat,
            event: wl_seat::Event,
            (): &(),
            _: &Connection,
            handle: &QueueHandle<Self>,
        ) {
            let wl_seat::Event::Capabilities {
                capabilities: WEnum::Value(capabilities),
            } = event
            else {
                return;
            };
            if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(handle, ()));
            }
            if capabilities.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(handle, ()));
            }
        }
    }

    impl Dispatch<WlKeyboard, ()> for Request {
        fn event(
            state: &mut Self,
            _: &WlKeyboard,
            event: wl_keyboard::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_keyboard::Event::Enter { serial, .. }
            | wl_keyboard::Event::Key { serial, .. } = event
            {
                state.serial = Some(serial);
            }
        }
    }

    impl Dispatch<WlPointer, ()> for Request {
        fn event(
            state: &mut Self,
            _: &WlPointer,
            event: wl_pointer::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_pointer::Event::Button { serial, .. } => state.serial = Some(serial),
                // The keyboard's focus says more than where the pointer is.
                wl_pointer::Event::Enter { serial, .. } => {
                    state.serial.get_or_insert(serial);
                }
                _ => {}
            }
        }
    }

    impl Dispatch<XdgActivationTokenV1, ()> for Request {
        fn event(
            state: &mut Self,
            _: &XdgActivationTokenV1,
            event: xdg_activation_token_v1::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_activation_token_v1::Event::Done { token } = event {
                state.token = Some(token);
            }
        }
    }

    delegate_noop!(Request: XdgActivationV1);
}
