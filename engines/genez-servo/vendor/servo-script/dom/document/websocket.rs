/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::Cell;
use std::collections::HashSet;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use dom_struct::dom_struct;
use js::context::JSContext;
use js::conversions::ToJSValConvertible;
use js::jsapi::JSObject;
use js::jsval::UndefinedValue;
use js::realm::AutoRealm;
use js::rust::{CustomAutoRooterGuard, HandleObject};
use js::typedarray::{ArrayBuffer, ArrayBufferU8, ArrayBufferView};
use net_traits::blob_url_store::UrlWithBlobClaim;
use net_traits::request::{
    CacheMode, CredentialsMode, RedirectMode, Referrer, RequestBuilder, RequestMode,
    ServiceWorkersMode,
};
use net_traits::{
    CoreResourceMsg, FetchChannels, MessageData, WEBSOCKET_SEND_BYTES, WEBSOCKET_SEND_MESSAGES,
    WebSocketDomAction, WebSocketNetworkEvent,
};
use profile_traits::generic_callback::GenericCallback as ProfileGenericCallback;
use script_bindings::cell::DomRefCell;
use script_bindings::reflector::{DomObject, reflect_weak_referenceable_dom_object_with_proto};
use servo_base::generic_channel::{LazyCallback, lazy_callback};
use servo_constellation_traits::BlobImpl;
use servo_url::{ImmutableOrigin, ServoUrl};

use crate::dom::bindings::buffer_source::create_buffer_source;
use crate::dom::bindings::codegen::Bindings::BlobBinding::BlobMethods;
use crate::dom::bindings::codegen::Bindings::WebSocketBinding::{BinaryType, WebSocketMethods};
use crate::dom::bindings::codegen::UnionTypes::StringOrStringSequence;
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::DomRoot;
use crate::dom::bindings::str::{DOMString, USVString, is_token};
use crate::dom::blob::Blob;
use crate::dom::closeevent::CloseEvent;
use crate::dom::csp::{GlobalCspReporting, Violation};
use crate::dom::event::{Event, EventBubbles, EventCancelable};
use crate::dom::eventtarget::EventTarget;
use crate::dom::globalscope::GlobalScope;
use crate::dom::messageevent::MessageEvent;
use crate::fetch::fetch::RequestWithGlobalScope;
use crate::tasks::task::TaskOnce;
use crate::tasks::task_source::SendableTaskSource;

#[derive(Clone, Copy, Debug, JSTraceable, MallocSizeOf, PartialEq)]
enum WebSocketRequestState {
    Connecting = 0,
    Open = 1,
    Closing = 2,
    Closed = 3,
}

// Close codes defined in https://tools.ietf.org/html/rfc6455#section-7.4.1
// Names are from https://github.com/mozilla/gecko-dev/blob/master/netwerk/protocol/websocket/nsIWebSocketChannel.idl
#[expect(dead_code)]
mod close_code {
    pub(crate) const NORMAL: u16 = 1000;
    pub(crate) const GOING_AWAY: u16 = 1001;
    pub(crate) const PROTOCOL_ERROR: u16 = 1002;
    pub(crate) const UNSUPPORTED_DATATYPE: u16 = 1003;
    pub(crate) const NO_STATUS: u16 = 1005;
    pub(crate) const ABNORMAL: u16 = 1006;
    pub(crate) const INVALID_PAYLOAD: u16 = 1007;
    pub(crate) const POLICY_VIOLATION: u16 = 1008;
    pub(crate) const TOO_LARGE: u16 = 1009;
    pub(crate) const EXTENSION_MISSING: u16 = 1010;
    pub(crate) const INTERNAL_ERROR: u16 = 1011;
    pub(crate) const TLS_FAILED: u16 = 1015;
}

fn close_the_websocket_connection(
    address: Trusted<WebSocket>,
    task_source: &SendableTaskSource,
    code: Option<u16>,
    reason: String,
) {
    task_source.queue(CloseTask {
        address,
        failed: false,
        code,
        reason: Some(reason),
    });
}

fn fail_the_websocket_connection(address: Trusted<WebSocket>, task_source: &SendableTaskSource) {
    task_source.queue(CloseTask {
        address,
        failed: true,
        code: Some(close_code::ABNORMAL),
        reason: None,
    });
}

#[dom_struct]
pub(crate) struct WebSocket {
    eventtarget: EventTarget,
    #[no_trace]
    url: ServoUrl,
    ready_state: Cell<WebSocketRequestState>,
    buffered_amount: Cell<u64>,
    pending_messages: Cell<usize>,
    #[no_trace]
    callback: DomRefCell<Option<LazyCallback<WebSocketDomAction>>>,
    binary_type: Cell<BinaryType>,
    protocol: DomRefCell<String>, // Subprotocol selected by server
}

impl WebSocket {
    fn new_inherited(url: ServoUrl, callback: LazyCallback<WebSocketDomAction>) -> WebSocket {
        WebSocket {
            eventtarget: EventTarget::new_inherited(),
            url,
            ready_state: Cell::new(WebSocketRequestState::Connecting),
            buffered_amount: Cell::new(0),
            pending_messages: Cell::new(0),
            callback: DomRefCell::new(Some(callback)),
            binary_type: Cell::new(BinaryType::Blob),
            protocol: Default::default(),
        }
    }

    fn new(
        cx: &mut JSContext,
        global: &GlobalScope,
        proto: Option<HandleObject>,
        url: ServoUrl,
        sender: LazyCallback<WebSocketDomAction>,
    ) -> DomRoot<WebSocket> {
        let websocket = reflect_weak_referenceable_dom_object_with_proto(
            cx,
            Rc::new(WebSocket::new_inherited(url, sender)),
            global,
            proto,
        );
        global.track_websocket(&websocket);
        websocket
    }

    fn notify_network(&self, action: WebSocketDomAction) -> bool {
        self.callback
            .borrow()
            .as_ref()
            .is_some_and(|channel| channel.send(action).is_ok())
    }

    fn abort(&self) {
        self.ready_state.set(WebSocketRequestState::Closing);
        // LazyCallback::send can block before the resource thread is ready.
        // Dropping the endpoint also cancels an upgrade in progress.
        self.callback.take();
        fail_the_websocket_connection(
            Trusted::new(self),
            &self
                .global()
                .task_manager()
                .websocket_task_source()
                .to_sendable(),
        );
    }

    fn begin_close(&self, code: Option<u16>, reason: Option<String>) {
        match self.ready_state.get() {
            WebSocketRequestState::Closing | WebSocketRequestState::Closed => {}
            WebSocketRequestState::Connecting => self.abort(),
            WebSocketRequestState::Open => {
                self.ready_state.set(WebSocketRequestState::Closing);
                if !self.notify_network(WebSocketDomAction::Close(code, reason)) {
                    self.abort();
                }
            }
        }
    }

    /// <https://websockets.spec.whatwg.org/#dom-websocket-send>
    fn send_impl(&self, len: u64, data: impl FnOnce() -> Option<MessageData>) -> ErrorResult {
        let state = self.ready_state.get();
        if state == WebSocketRequestState::Connecting {
            return Err(Error::InvalidState(Some(
                "Cannot send while socket is connecting".into(),
            )));
        }
        // Bytes sent after close still count, but must never reach the wire.
        let amount = self.buffered_amount.get().saturating_add(len);
        self.buffered_amount.set(amount);
        if state != WebSocketRequestState::Open {
            return Ok(());
        }
        // Reserve before copying a typed array or materializing a Blob.
        let pending = self.pending_messages.get();
        if amount > WEBSOCKET_SEND_BYTES as u64 || pending >= WEBSOCKET_SEND_MESSAGES {
            self.abort();
            return Ok(());
        }
        let Some(data) = data() else {
            self.abort();
            return Ok(());
        };
        self.pending_messages.set(pending + 1);
        if !self.notify_network(WebSocketDomAction::SendMessage(data)) {
            self.abort();
        }
        Ok(())
    }

    pub(crate) fn origin(&self) -> ImmutableOrigin {
        self.url.origin()
    }

    /// <https://websockets.spec.whatwg.org/#make-disappear>
    /// Returns true if any action was taken.
    pub(crate) fn make_disappear(&self) -> bool {
        let result = self.ready_state.get() != WebSocketRequestState::Closed;
        // Navigation uses the reserved Going Away code, unavailable to scripts.
        self.begin_close(Some(close_code::GOING_AWAY), None);
        result
    }
}

impl WebSocketMethods<crate::DomTypeHolder> for WebSocket {
    /// <https://websockets.spec.whatwg.org/#dom-websocket-websocket>
    fn Constructor(
        cx: &mut JSContext,
        global: &GlobalScope,
        proto: Option<HandleObject>,
        url: DOMString,
        protocols: Option<StringOrStringSequence>,
    ) -> Fallible<DomRoot<WebSocket>> {
        // Step 1. Let baseURL be this's relevant settings object's API base URL.
        let base_url = global.api_base_url();
        // Step 2. Let urlRecord be the result of applying the URL parser to url with baseURL.
        // Step 3. If urlRecord is failure, then throw a "SyntaxError" DOMException.
        let mut url_record = ServoUrl::parse_with_base(Some(&base_url), &url.str())
            .or(Err(Error::Syntax(Some("Failed to parse url".into()))))?;

        // Step 4. If urlRecord’s scheme is "http", then set urlRecord’s scheme to "ws".
        // Step 5. Otherwise, if urlRecord’s scheme is "https", set urlRecord’s scheme to "wss".
        // Step 6. If urlRecord’s scheme is not "ws" or "wss", then throw a "SyntaxError" DOMException.
        match url_record.scheme() {
            "http" => {
                url_record
                    .as_mut_url()
                    .set_scheme("ws")
                    .expect("Can't set scheme from http to ws");
            }
            "https" => {
                url_record
                    .as_mut_url()
                    .set_scheme("wss")
                    .expect("Can't set scheme from https to wss");
            }
            "ws" | "wss" => {}
            _ => {
                return Err(Error::Syntax(Some("Forbidden URL scheme".into())));
            }
        }

        // Step 7. If urlRecord’s fragment is non-null, then throw a "SyntaxError" DOMException.
        if url_record.fragment().is_some() {
            return Err(Error::Syntax(Some("Forbidden URL fragment".into())));
        }

        // Step 8. If protocols is a string, set protocols to a sequence consisting of just that string.
        let protocols = protocols.map_or(vec![], |p| match p {
            StringOrStringSequence::String(string) => vec![string.into()],
            StringOrStringSequence::StringSequence(seq) => {
                seq.into_iter().map(String::from).collect()
            }
        });

        // Step 9. If any of the values in protocols occur more than once or otherwise fail to match the requirements
        // for elements that comprise the value of `Sec-WebSocket-Protocol` fields as defined by The WebSocket protocol,
        // then throw a "SyntaxError" DOMException.
        let mut seen = HashSet::new();
        for protocol in &protocols {
            if protocols.len() > 1 && !seen.insert(protocol.as_str()) {
                return Err(Error::Syntax(Some("Duplicate protocol header".into())));
            }

            // https://tools.ietf.org/html/rfc6455#section-4.1
            if !is_token(protocol.as_bytes()) {
                return Err(Error::Syntax(Some(
                    "Protocol header field is not a valid token".into(),
                )));
            }
        }

        // Create the interface for communication with the resource thread
        let (dom_action_sender, resource_action_receiver) = lazy_callback();

        // Step 12. Establish a WebSocket connection given urlRecord, protocols, and client.
        let ws = WebSocket::new(cx, global, proto, url_record.clone(), dom_action_sender);
        let address = Trusted::new(&*ws);

        // https://websockets.spec.whatwg.org/#concept-websocket-establish
        //
        // Let request be a new request, whose URL is requestURL, client is client, service-workers
        // mode is "none", referrer is "no-referrer", mode is "websocket", credentials mode is
        // "include", cache mode is "no-store" , and redirect mode is "error"
        let request = RequestBuilder::new(
            global.webview_id(),
            UrlWithBlobClaim::from_url_without_having_claimed_blob(url_record.clone()),
            Referrer::NoReferrer,
        )
        .with_global_scope(global)
        .mode(RequestMode::WebSocket {
            protocols,
            original_url: url_record,
        })
        .service_workers_mode(ServiceWorkersMode::None)
        .credentials_mode(CredentialsMode::Include)
        .cache_mode(CacheMode::NoStore)
        .redirect_mode(RedirectMode::Error);

        let task_source = global.task_manager().websocket_task_source().to_sendable();
        let resource_event_sender = ProfileGenericCallback::new(move |message| {
            match message.unwrap_or(WebSocketNetworkEvent::Fail) {
                WebSocketNetworkEvent::ReportCSPViolations(violations) => {
                    let task = ReportCSPViolationTask {
                        websocket: address.clone(),
                        violations,
                    };
                    task_source.queue(task);
                }
                WebSocketNetworkEvent::ConnectionEstablished { protocol_in_use } => {
                    let open_thread = ConnectionEstablishedTask {
                        address: address.clone(),
                        protocol_in_use,
                    };
                    task_source.queue(open_thread);
                }
                WebSocketNetworkEvent::MessageReceived(message) => {
                    let message_thread = MessageReceivedTask {
                        address: address.clone(),
                        message,
                    };
                    task_source.queue(message_thread);
                }
                WebSocketNetworkEvent::MessagesSent { bytes, count } => {
                    task_source.queue(BufferedAmountTask {
                        address: address.clone(),
                        bytes,
                        count,
                    });
                }
                WebSocketNetworkEvent::Fail => {
                    fail_the_websocket_connection(address.clone(), &task_source);
                }
                WebSocketNetworkEvent::Close(code, reason) => {
                    close_the_websocket_connection(address.clone(), &task_source, code, reason);
                }
            }
        })
        .expect("Couldn't create web socket callback.");

        let channels = FetchChannels::WebSocket {
            event_sender: resource_event_sender,
            action_receiver: resource_action_receiver,
        };
        if global
            .core_resource_thread()
            .send(CoreResourceMsg::Fetch(request, channels))
            .is_err()
        {
            ws.abort();
        }

        Ok(ws)
    }

    // https://html.spec.whatwg.org/multipage/#handler-websocket-onopen
    event_handler!(open, GetOnopen, SetOnopen);

    // https://html.spec.whatwg.org/multipage/#handler-websocket-onclose
    event_handler!(close, GetOnclose, SetOnclose);

    // https://html.spec.whatwg.org/multipage/#handler-websocket-onerror
    event_handler!(error, GetOnerror, SetOnerror);

    // https://html.spec.whatwg.org/multipage/#handler-websocket-onmessage
    event_handler!(message, GetOnmessage, SetOnmessage);

    /// <https://html.spec.whatwg.org/multipage/#dom-websocket-url>
    fn Url(&self) -> DOMString {
        DOMString::from(self.url.as_str())
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-websocket-readystate>
    fn ReadyState(&self) -> u16 {
        self.ready_state.get() as u16
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-websocket-bufferedamount>
    fn BufferedAmount(&self) -> u64 {
        self.buffered_amount.get()
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-websocket-binarytype>
    fn BinaryType(&self) -> BinaryType {
        self.binary_type.get()
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-websocket-binarytype>
    fn SetBinaryType(&self, btype: BinaryType) {
        self.binary_type.set(btype)
    }

    /// <https://html.spec.whatwg.org/multipage/#dom-websocket-protocol>
    fn Protocol(&self) -> DOMString {
        DOMString::from(self.protocol.borrow().clone())
    }

    /// <https://websockets.spec.whatwg.org/#dom-websocket-extensions>
    fn Extensions(&self) -> DOMString {
        // The transport rejects all extensions until a matching codec exists.
        DOMString::new()
    }

    /// <https://websockets.spec.whatwg.org/#dom-websocket-send>
    fn Send(&self, data: USVString) -> ErrorResult {
        self.send_impl(data.0.len() as u64, || Some(MessageData::Text(data.0)))
    }

    fn Send_(&self, blob: &Blob) -> ErrorResult {
        let size = blob.Size();
        self.send_impl(size, || {
            blob.get_bytes()
                .ok()
                .filter(|bytes| bytes.len() as u64 == size)
                .map(MessageData::Binary)
        })
    }

    fn Send__(&self, array: CustomAutoRooterGuard<ArrayBuffer>) -> ErrorResult {
        self.send_impl(array.len() as u64, || {
            array.to_vec().map(MessageData::Binary)
        })
    }

    fn Send___(&self, array: CustomAutoRooterGuard<ArrayBufferView>) -> ErrorResult {
        self.send_impl(array.len() as u64, || {
            array.to_vec().map(MessageData::Binary)
        })
    }

    /// <https://websockets.spec.whatwg.org/#dom-websocket-close>
    fn Close(&self, code: Option<u16>, reason: Option<USVString>) -> ErrorResult {
        // Step 1. If code is present, but is neither an integer equal to 1000 nor an integer in the range 3000 to 4999, inclusive, throw an "InvalidAccessError" DOMException.
        if let Some(code) = code
            && code != close_code::NORMAL
            && !(3000..=4999).contains(&code)
        {
            return Err(Error::InvalidAccess(Some(
                "Invalid WebSocket connection close code".into(),
            )));
        }

        // Step 2.2. If reasonBytes is longer than 123 bytes, then throw a "SyntaxError" DOMException.
        if let Some(ref reason) = reason
            && reason.0.len() > 123
        {
            return Err(Error::Syntax(Some("Reason too long".to_string())));
        }

        self.begin_close(code, reason.map(|reason| reason.0));
        Ok(()) // Return Ok
    }
}

struct ReportCSPViolationTask {
    websocket: Trusted<WebSocket>,
    violations: Vec<Violation>,
}

impl TaskOnce for ReportCSPViolationTask {
    fn run_once(self, cx: &mut JSContext) {
        let global = self.websocket.root().global();
        global.report_csp_violations(cx, self.violations, None, None);
    }
}

/// Task queued when *the WebSocket connection is established*.
/// <https://html.spec.whatwg.org/multipage/#feedback-from-the-protocol:concept-websocket-established>
struct ConnectionEstablishedTask {
    address: Trusted<WebSocket>,
    protocol_in_use: Option<String>,
}

impl TaskOnce for ConnectionEstablishedTask {
    /// <https://html.spec.whatwg.org/multipage/#feedback-from-the-protocol:concept-websocket-established>
    fn run_once(self, cx: &mut JSContext) {
        let ws = self.address.root();

        // close() can run between network acceptance and delivery of this task.
        if ws.ready_state.get() != WebSocketRequestState::Connecting {
            return;
        }
        ws.ready_state.set(WebSocketRequestState::Open);

        // Step 3.
        if let Some(protocol_name) = self.protocol_in_use {
            *ws.protocol.borrow_mut() = protocol_name;
        };

        // Step 4.
        ws.upcast().fire_event(cx, atom!("open"));
    }
}

struct BufferedAmountTask {
    address: Trusted<WebSocket>,
    bytes: u64,
    count: usize,
}

impl TaskOnce for BufferedAmountTask {
    // Retire only bytes actually flushed, and only on the next event-loop turn.
    fn run_once(self, _cx: &mut JSContext) {
        let ws = self.address.root();
        ws.buffered_amount
            .set(ws.buffered_amount.get().saturating_sub(self.bytes));
        ws.pending_messages
            .set(ws.pending_messages.get().saturating_sub(self.count));
    }
}

struct CloseTask {
    address: Trusted<WebSocket>,
    failed: bool,
    code: Option<u16>,
    reason: Option<String>,
}

impl TaskOnce for CloseTask {
    fn run_once(self, cx: &mut JSContext) {
        let ws = self.address.root();

        if ws.ready_state.get() == WebSocketRequestState::Closed {
            // Do nothing if already closed.
            return;
        }

        // Perform _the WebSocket connection is closed_ steps.
        // https://html.spec.whatwg.org/multipage/#closeWebSocket

        // Step 1.
        ws.ready_state.set(WebSocketRequestState::Closed);
        ws.callback.take();

        // Step 2.
        if self.failed {
            ws.upcast().fire_event(cx, atom!("error"));
        }

        // Step 3.
        let clean_close = !self.failed;
        let code = self.code.unwrap_or(close_code::NO_STATUS);
        let reason = DOMString::from(self.reason.unwrap_or_default());
        let close_event = CloseEvent::new(
            cx,
            &ws.global(),
            atom!("close"),
            EventBubbles::DoesNotBubble,
            EventCancelable::NotCancelable,
            clean_close,
            code,
            reason,
        );
        close_event.upcast::<Event>().fire(cx, ws.upcast());
    }
}

struct MessageReceivedTask {
    address: Trusted<WebSocket>,
    message: MessageData,
}

impl TaskOnce for MessageReceivedTask {
    fn run_once(self, cx: &mut JSContext) {
        let ws = self.address.root();
        debug!(
            "MessageReceivedTask::handler({:p}): readyState={:?}",
            &*ws,
            ws.ready_state.get()
        );

        // Return receive credit even when close() overtook this task.
        let bytes = match &self.message {
            MessageData::Text(text) => text.len(),
            MessageData::Binary(data) => data.len(),
        };
        ws.notify_network(WebSocketDomAction::MessageConsumed(bytes));
        if ws.ready_state.get() != WebSocketRequestState::Open {
            return;
        }

        // Step 2-5.
        let global = ws.global();
        let mut realm = AutoRealm::new(
            cx,
            NonNull::new(ws.reflector().get_jsobject().get()).unwrap(),
        );
        let cx = &mut *realm;
        rooted!(&in(cx) let mut message = UndefinedValue());
        match self.message {
            MessageData::Text(text) => text.to_jsval(cx, message.handle_mut()),
            MessageData::Binary(data) => match ws.binary_type.get() {
                BinaryType::Blob => {
                    let blob =
                        Blob::new(cx, &global, BlobImpl::new_from_bytes(data, String::new()));
                    blob.to_jsval(cx, message.handle_mut());
                }
                BinaryType::Arraybuffer => {
                    rooted!(&in(cx) let mut array_buffer = ptr::null_mut::<JSObject>());
                    if create_buffer_source::<ArrayBufferU8>(cx, &data, array_buffer.handle_mut())
                        .is_err()
                    {
                        ws.abort();
                        return;
                    }

                    (*array_buffer).to_jsval(cx, message.handle_mut());
                }
            },
        }
        MessageEvent::dispatch_jsval(
            cx,
            ws.upcast(),
            &global,
            message.handle(),
            Some(ws.origin().ascii_serialization().as_ref()),
            None,
            vec![],
        );
    }
}
