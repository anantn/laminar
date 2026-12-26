//! SDL uses XDG_ACTIVATION_TOKEN on first show. For another process already
//! showing, use the same protocol on SDL's display, with our own event queue.
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::{Backend, ObjectId},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_keyboard::{self, WlKeyboard}, wl_pointer::{self, WlPointer}, wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat}, wl_surface::WlSurface},
};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1}, xdg_activation_v1::XdgActivationV1,
};

pub const ID: &str = "com.dreambard.laminar";

pub struct Display {
    connection: Connection,
    surface: WlSurface,
    manager: XdgActivationV1,
    seat: Option<WlSeat>,
    queue: EventQueue<Input>,
    input: Input,
}

#[derive(Default)]
struct Input {
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    serial: Option<u32>,
    token: Option<String>,
}

impl Display {
    pub fn new(window: &sdl3::video::Window) -> Option<Self> {
        use sdl3::sys::{properties::SDL_GetPointerProperty, video::*};
        // This field drops before the canvas and its video subsystem.
        let get = |name| unsafe { SDL_GetPointerProperty(SDL_GetWindowProperties(window.raw()), name, std::ptr::null_mut()) };
        let display = get(SDL_PROP_WINDOW_WAYLAND_DISPLAY_POINTER);
        let surface = get(SDL_PROP_WINDOW_WAYLAND_SURFACE_POINTER);
        if display.is_null() || surface.is_null() { return None; }
        let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }.ok()?;
        let surface = WlSurface::from_id(&connection, id).ok()?;
        let (globals, queue) = registry_queue_init(&connection).ok()?;
        let q = queue.handle();
        let manager = globals.bind(&q, 1..=1, ()).ok()?;
        let seat = if super::streams::desktop() { globals.bind(&q, 3..=5, ()).ok() } else { None };
        let _ = connection.flush();
        Some(Self { connection, surface, manager, seat, queue, input: Input::default() })
    }

    pub fn pump(&mut self) {
        let _ = self.queue.dispatch_pending(&mut self.input);
    }

    pub fn token(&mut self) -> Option<String> {
        self.pump();
        let request = self.manager.get_activation_token(&self.queue.handle(), ());
        request.set_surface(&self.surface);
        request.set_app_id(ID.into());
        if let (Some(seat), Some(serial)) = (&self.seat, self.input.serial) {
            request.set_serial(serial, seat);
        }
        request.commit();
        self.queue.roundtrip(&mut self.input).ok()?;
        self.input.token.take().filter(|t| !t.contains(['\n', '\r']))
    }

    pub fn activate(&self, token: String) -> bool {
        // Hyprland 0.57 accepts the token but leaves the list in front.
        // Only for an explicit Show, focus this process's own existing window.
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            let pid = std::process::id();
            std::thread::spawn(move || {
                use std::process::{Command, Stdio};
                let _ = Command::new("hyprctl").arg("dispatch")
                    .arg(format!(r#"hl.dsp.focus({{window="pid:{pid}"}})"#))
                    .stdin(Stdio::null()).stdout(Stdio::null()).status();
            });
        }
        if token.is_empty() { return false; }
        self.manager.activate(token, &self.surface);
        self.connection.flush().is_ok()
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for Input {
    fn event(i: &mut Self, req: &XdgActivationTokenV1, e: xdg_activation_token_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_activation_token_v1::Event::Done { token } = e {
            i.token = Some(token);
            req.destroy();
        }
    }
}
impl Dispatch<WlSeat, ()> for Input {
    fn event(i: &mut Self, seat: &WlSeat, e: wl_seat::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(has) } = e else { return };
        if has.contains(wl_seat::Capability::Pointer) {
            i.pointer.get_or_insert_with(|| seat.get_pointer(q, ()));
        } else if let Some(p) = i.pointer.take() {
            p.release();
        }
        if has.contains(wl_seat::Capability::Keyboard) {
            i.keyboard.get_or_insert_with(|| seat.get_keyboard(q, ()));
        } else if let Some(k) = i.keyboard.take() {
            k.release();
        }
    }
}
impl Dispatch<WlKeyboard, ()> for Input {
    fn event(i: &mut Self, _: &WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_keyboard::Event::Enter { serial, .. } | wl_keyboard::Event::Key { serial, .. } => i.serial = Some(serial),
            wl_keyboard::Event::Leave { .. } => i.serial = None,
            _ => {}
        }
    }
}
impl Dispatch<WlPointer, ()> for Input {
    fn event(i: &mut Self, _: &WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { serial, .. } = e { i.serial = Some(serial); }
    }
}
impl Dispatch<WlRegistry, GlobalListContents> for Input {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
wayland_client::delegate_noop!(Input: ignore XdgActivationV1);
