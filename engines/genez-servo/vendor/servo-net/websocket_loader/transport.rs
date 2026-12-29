/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! One full-duplex task per socket. Never wait on the JS thread and never
//! accumulate an unbounded queue of messages on either side of the transport.

use std::sync::Arc;
use std::time::Duration;

use async_tungstenite::tokio::ConnectStream;
use async_tungstenite::{WebSocketReceiver, WebSocketSender, WebSocketStream};
use futures::{SinkExt, StreamExt};
use net_traits::{MessageData, WEBSOCKET_SEND_MESSAGES, WebSocketDomAction, WebSocketNetworkEvent};
use servo_base::generic_channel::CallbackSetter;
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{sleep, timeout};
use tungstenite::Message;
use tungstenite::protocol::CloseFrame;

use super::Events;

const RECEIVE_BYTES: usize = 4 * 1024 * 1024;
const RECEIVE_MESSAGES: usize = 128;
const BATCH_BYTES: usize = 64 * 1024;
const BATCH_MESSAGES: usize = 32;
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

// An empty message still requires an event. A message larger than the window
// waits until all queued events have been consumed and occupies it alone.
fn receive_cost(bytes: usize) -> usize {
    bytes.clamp(RECEIVE_BYTES / RECEIVE_MESSAGES, RECEIVE_BYTES)
}

pub(super) struct DomChannel {
    pending: mpsc::Receiver<WebSocketDomAction>,
    window: Arc<Semaphore>,
}

impl DomChannel {
    pub(super) fn new(actions: CallbackSetter<WebSocketDomAction>) -> Self {
        // Reserve the last slot for close(), even after a full burst of send().
        let (sender, pending) = mpsc::channel(WEBSOCKET_SEND_MESSAGES + 1);
        let window = Arc::new(Semaphore::new(RECEIVE_BYTES));
        let credits = window.clone();
        let mut sender = Some(sender);
        actions.set_callback(move |action| {
            let Some(tx) = &sender else { return };
            if let Ok(action) = action {
                if let WebSocketDomAction::MessageConsumed(bytes) = action {
                    credits.add_permits(receive_cost(bytes));
                    return;
                }
                if tx.try_send(action).is_ok() {
                    return;
                }
            }
            // Fail closed on a broken channel. Wake a paused reader too.
            sender = None;
            credits.close();
        });
        Self { pending, window }
    }

    pub(super) fn closed(&self) -> bool {
        self.pending.is_closed()
    }

    pub(super) async fn cancelled(&mut self) {
        // There are no legal data or close actions before the open event.
        let _ = self.pending.recv().await;
    }
}

async fn read(
    mut receiver: WebSocketReceiver<ConnectStream>,
    events: &Events,
    window: &Semaphore,
) -> Result<Option<CloseFrame>, ()> {
    while let Some(Ok(message)) = receiver.next().await {
        let len = message.len();
        let message = match message {
            Message::Text(text) => MessageData::Text(text.as_str().to_owned()),
            Message::Binary(bytes) => MessageData::Binary(bytes.into()),
            // Tungstenite queues and flushes Pong on the next read.
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(frame) => return Ok(frame),
            Message::Frame(_) => return Err(()),
        };
        window
            .acquire_many(receive_cost(len) as u32)
            .await
            .map_err(|_| ())?
            .forget();
        events
            .send(WebSocketNetworkEvent::MessageReceived(message))
            .map_err(|_| ())?;
    }
    Err(())
}

/// Coalesce only messages that are ready now. A single update never waits
/// for a timer or a second send. The DOM gets one receipt per successful flush.
async fn write_batch(
    sender: &mut WebSocketSender<ConnectStream>,
    pending: &mut mpsc::Receiver<WebSocketDomAction>,
    events: &Events,
    mut action: WebSocketDomAction,
) -> Result<bool, ()> {
    let mut bytes = 0;
    let mut count = 0;
    let mut close = None;
    loop {
        let message = match action {
            WebSocketDomAction::SendMessage(MessageData::Text(text)) => Message::Text(text.into()),
            WebSocketDomAction::SendMessage(MessageData::Binary(data)) => {
                Message::Binary(data.into())
            }
            WebSocketDomAction::Close(code, reason) => {
                close = Some(code.map(|code| CloseFrame {
                    code: code.into(),
                    reason: reason.unwrap_or_default().into(),
                }));
                break;
            }
            WebSocketDomAction::MessageConsumed(_) => return Err(()),
        };
        bytes += message.len();
        count += 1;
        sender.feed(message).await.map_err(|_| ())?;
        if bytes >= BATCH_BYTES || count >= BATCH_MESSAGES {
            break;
        }
        let Ok(next) = pending.try_recv() else { break };
        action = next;
    }
    if count > 0 {
        sender.flush().await.map_err(|_| ())?;
        events
            .send(WebSocketNetworkEvent::MessagesSent {
                bytes: bytes as u64,
                count,
            })
            .map_err(|_| ())?;
    }
    if let Some(frame) = close {
        sender.close(frame).await.map_err(|_| ())?;
        return Ok(true);
    }
    Ok(false)
}

async fn write(
    sender: &mut WebSocketSender<ConnectStream>,
    pending: &mut mpsc::Receiver<WebSocketDomAction>,
    events: &Events,
) {
    while let Some(first) = pending.recv().await {
        // A worker can disappear immediately after queueing Going Away.
        // Deliver the accepted FIFO, including its final close, before EOF.
        match timeout(WRITE_TIMEOUT, write_batch(sender, pending, events, first)).await {
            Ok(Ok(false)) => {}
            Ok(Ok(true)) => {
                // The read half continues waiting for the peer's reply.
                sleep(CLOSE_TIMEOUT).await;
                return;
            }
            _ => return,
        }
    }
}

pub(super) async fn run(
    socket: WebSocketStream<ConnectStream>,
    events: Events,
    mut dom: DomChannel,
) {
    let (mut sender, receiver) = socket.split();
    // Reading must continue during a blocked write, including control frames.
    let result = tokio::select! {
        frame = read(receiver, &events, &dom.window) => frame,
        _ = write(&mut sender, &mut dom.pending, &events) => Err(()),
    };
    let event = match result {
        // A peer-initiated close queues a reply. Flush it before reporting a clean close.
        Ok(frame) if matches!(timeout(CLOSE_TIMEOUT, sender.flush()).await, Ok(Ok(()))) => {
            let (code, reason) = frame.map_or((None, String::new()), |frame| {
                (Some(frame.code.into()), frame.reason.to_string())
            });
            WebSocketNetworkEvent::Close(code, reason)
        }
        _ => WebSocketNetworkEvent::Fail,
    };
    let _ = events.send(event);
}
