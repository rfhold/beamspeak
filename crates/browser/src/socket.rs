//! The WebSocket to the server.

use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use web_sys::{BinaryType, Event, MessageEvent, WebSocket};

use crate::describe;

pub enum SocketEvent {
    Opened,
    Received(Vec<u8>),
    Closed,
}

/// Closes once the last clone is dropped, without reporting it.
#[derive(Clone)]
pub struct Socket(Rc<Inner>);

struct Inner {
    socket: WebSocket,
    _on_open: Closure<dyn Fn(Event)>,
    _on_message: Closure<dyn Fn(MessageEvent)>,
    _on_close: Closure<dyn Fn(Event)>,
}

impl Socket {
    pub fn open(url: &str, report: impl Fn(SocketEvent) + 'static) -> Result<Self, String> {
        beamspeak_core::connection_address(url)
            .ok_or("use wss:// or a local development server")?;
        let socket = WebSocket::new(url).map_err(describe)?;
        socket.set_binary_type(BinaryType::Arraybuffer);
        let report = Rc::new(report);

        let on_open = Closure::<dyn Fn(Event)>::new({
            let report = Rc::clone(&report);
            move |_| report(SocketEvent::Opened)
        });
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        let on_message = Closure::<dyn Fn(MessageEvent)>::new({
            let report = Rc::clone(&report);
            move |event: MessageEvent| {
                let message = js_sys::Uint8Array::new(&event.data()).to_vec();
                report(SocketEvent::Received(message));
            }
        });
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        let on_close = Closure::<dyn Fn(Event)>::new(move |_| {
            // Later, because reporting may drop this very closure.
            let report = Rc::clone(&report);
            spawn_local(async move { report(SocketEvent::Closed) });
        });
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));

        Ok(Self(Rc::new(Inner {
            socket,
            _on_open: on_open,
            _on_message: on_message,
            _on_close: on_close,
        })))
    }

    pub fn send(&self, message: &[u8]) {
        // Fails only while connecting, when there is nothing to send.
        let _ = self.0.socket.send_with_u8_array(message);
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        let _ = self.socket.close();
    }
}
