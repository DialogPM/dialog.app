//! The server's WebSocket through the browser's `WebSocket` (engine/net.rs).
//!
//! A browser cannot set headers on a WebSocket: the device token goes in the `token` query
//! parameter, which the server accepts on /v1/ws only (server-rs/src/auth.rs). Nor does it
//! tell why a connection failed (no HTTP status): net.rs asks the HTTP API instead.

use std::cell::RefCell;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{Sink, Stream};
use tokio::sync::{mpsc, oneshot};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::{CloseEvent, MessageEvent, WebSocket};

/// What net.rs reads and writes (the subset of tungstenite's `Message` it uses).
#[derive(Debug)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Close(Option<u16>),
}

type Handlers = (
    Closure<dyn FnMut()>,
    Closure<dyn FnMut(MessageEvent)>,
    Closure<dyn FnMut(CloseEvent)>,
    Closure<dyn FnMut(web_sys::Event)>,
);

/// The socket and its event handlers; closed when both halves are dropped.
struct Shared {
    ws: WebSocket,
    _handlers: Handlers,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.ws.set_onopen(None);
        self.ws.set_onmessage(None);
        self.ws.set_onclose(None);
        self.ws.set_onerror(None);
        let _ = self.ws.close();
    }
}

pub struct WsSink(Rc<Shared>);
pub struct WsStream {
    rx: mpsc::UnboundedReceiver<Result<WsMessage, String>>,
    _shared: Rc<Shared>,
}

/// Opens the socket; fails if it is not open within `timeout`.
pub async fn connect(url: &str, timeout: Duration) -> Result<(WsSink, WsStream), String> {
    let ws = WebSocket::new(url).map_err(|e| format!("websocket: {e:?}"))?;
    ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
    let (tx, rx) = mpsc::unbounded_channel();
    let (open_tx, open_rx) = oneshot::channel::<Result<(), String>>();
    let open_tx = Rc::new(RefCell::new(Some(open_tx)));

    let on_open = {
        let open_tx = open_tx.clone();
        Closure::<dyn FnMut()>::new(move || {
            if let Some(t) = open_tx.borrow_mut().take() {
                let _ = t.send(Ok(()));
            }
        })
    };
    let on_message = {
        let tx = tx.clone();
        Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let data = e.data();
            let msg = if let Some(s) = data.as_string() {
                WsMessage::Text(s)
            } else if let Ok(buf) = data.dyn_into::<js_sys::ArrayBuffer>() {
                WsMessage::Binary(js_sys::Uint8Array::new(&buf).to_vec())
            } else {
                return;
            };
            let _ = tx.send(Ok(msg));
        })
    };
    let on_close = {
        let tx = tx.clone();
        let open_tx = open_tx.clone();
        Closure::<dyn FnMut(CloseEvent)>::new(move |e: CloseEvent| {
            if let Some(t) = open_tx.borrow_mut().take() {
                let _ = t.send(Err(format!("websocket closed before opening (code {})", e.code())));
            }
            let _ = tx.send(Ok(WsMessage::Close(Some(e.code()))));
        })
    };
    let on_error = {
        let tx = tx.clone();
        let open_tx = open_tx.clone();
        Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if let Some(t) = open_tx.borrow_mut().take() {
                let _ = t.send(Err("websocket connection failed".into()));
            }
            let _ = tx.send(Err("websocket error".into()));
        })
    };
    ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
    ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    ws.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    let shared = Rc::new(Shared { ws, _handlers: (on_open, on_message, on_close, on_error) });

    match super::rt::timeout(timeout, open_rx).await {
        Ok(Ok(Ok(()))) => Ok((WsSink(shared.clone()), WsStream { rx, _shared: shared })),
        Ok(Ok(Err(e))) => Err(e),
        Ok(Err(_)) => Err("websocket dropped".into()),
        Err(_) => Err("websocket connect timed out".into()),
    }
}

impl Sink<WsMessage> for WsSink {
    type Error = String;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), String>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, item: WsMessage) -> Result<(), String> {
        let ws = &self.0.ws;
        match item {
            WsMessage::Text(t) => ws.send_with_str(&t),
            WsMessage::Binary(b) => ws.send_with_u8_array(&b),
            WsMessage::Close(_) => ws.close(),
        }
        .map_err(|e| format!("websocket send: {e:?}"))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), String>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), String>> {
        let _ = self.0.ws.close();
        Poll::Ready(Ok(()))
    }
}

impl Stream for WsStream {
    type Item = Result<WsMessage, String>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}
