//! One virtual pointer (`zwlr_virtual_pointer_v1`) for a whole session: buttons, and scrolling as a
//! trackpad does it, in fractions and without the app's own wheel animation behind it.
//!
//! Movement goes through Hyprland instead: this protocol only knows shares of all monitors together.

use std::time::Instant;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use crate::protocol::Button;

/// Codes from linux/input-event-codes.h.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ZwlrVirtualPointerV1);

pub struct Pointer {
    queue: EventQueue<State>,
    device: ZwlrVirtualPointerV1,
    started: Instant,
}

impl Pointer {
    pub fn connect() -> Result<Self, String> {
        let connection = Connection::connect_to_env().map_err(|e| format!("Wayland pointer: {e}"))?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(|e| format!("Wayland pointer: {e}"))?;
        let handle = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|e| format!("Wayland seat: {e}"))?;
        let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&handle, 1..=1, ())
            .map_err(|e| format!("Wayland virtual pointer: {e}"))?;
        let device = manager.create_virtual_pointer(Some(&seat), &handle, ());
        let mut pointer = Self { queue, device, started: Instant::now() };
        pointer.sync()?;
        Ok(pointer)
    }

    pub fn button(&mut self, button: Button, pressed: bool) -> Result<(), String> {
        let code = match button { Button::Left => BTN_LEFT, Button::Right => BTN_RIGHT };
        self.device.button(self.time(), code, if pressed { ButtonState::Pressed } else { ButtonState::Released });
        self.device.frame();
        self.sync()
    }

    /// Scrolls by these axis values, as fingers on a trackpad. No stop follows: apps would add a
    /// coast of their own to the one the phone sends.
    pub fn scroll(&mut self, dx: f64, dy: f64) -> Result<(), String> {
        let time = self.time();
        self.device.axis_source(AxisSource::Finger);
        for (axis, value) in [(Axis::HorizontalScroll, dx), (Axis::VerticalScroll, dy)] {
            if value != 0.0 {
                self.device.axis(time, axis, value);
            }
        }
        self.device.frame();
        self.sync()
    }

    fn time(&self) -> u32 {
        u32::try_from(self.started.elapsed().as_millis() % u128::from(u32::MAX)).unwrap_or(0)
    }

    /// Waits until the compositor has it, so that what follows elsewhere comes after.
    fn sync(&mut self) -> Result<(), String> {
        self.queue.roundtrip(&mut State).map(|_| ()).map_err(|e| format!("Wayland pointer: {e}"))
    }
}
