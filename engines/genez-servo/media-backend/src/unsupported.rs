#![forbid(unsafe_code)]
//! Contracts which the playback adapter cannot provide fail explicitly.
use servo_media_streams::{MediaOutput, MediaSocket, MediaStreamId};
use servo_media_webrtc::*;

pub struct NoOutput;
impl MediaOutput for NoOutput {
    fn add_stream(&mut self, _: &MediaStreamId) {}
}
pub struct NoSocket;
impl MediaSocket for NoSocket {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
pub struct NoRtc;
fn error() -> WebRtcError {
    WebRtcError::Backend("WebRTC is not implemented by the native playback adapter".into())
}
impl WebRtcBackend for crate::GStreamerBackend {
    type Controller = NoRtc;
    fn construct_webrtc_controller(_: Box<dyn WebRtcSignaller>, _: WebRtcController) -> NoRtc {
        NoRtc
    }
}
impl WebRtcControllerBackend for NoRtc {
    fn configure(&mut self, _: &str, _: BundlePolicy) -> WebRtcResult {
        Err(error())
    }
    fn set_remote_description(
        &mut self,
        _: SessionDescription,
        _: Box<dyn FnOnce() + Send>,
    ) -> WebRtcResult {
        Err(error())
    }
    fn set_local_description(
        &mut self,
        _: SessionDescription,
        _: Box<dyn FnOnce() + Send>,
    ) -> WebRtcResult {
        Err(error())
    }
    fn add_ice_candidate(&mut self, _: IceCandidate) -> WebRtcResult {
        Err(error())
    }
    fn create_offer(&mut self, _: Box<dyn FnOnce(SessionDescription) + Send>) -> WebRtcResult {
        Err(error())
    }
    fn create_answer(&mut self, _: Box<dyn FnOnce(SessionDescription) + Send>) -> WebRtcResult {
        Err(error())
    }
    fn add_stream(&mut self, _: &MediaStreamId) -> WebRtcResult {
        Err(error())
    }
    fn create_data_channel(&mut self, _: &DataChannelInit) -> WebRtcDataChannelResult {
        Err(error())
    }
    fn close_data_channel(&mut self, _: &DataChannelId) -> WebRtcResult {
        Err(error())
    }
    fn send_data_channel_message(
        &mut self,
        _: &DataChannelId,
        _: &DataChannelMessage,
    ) -> WebRtcResult {
        Err(error())
    }
    fn internal_event(&mut self, _: thread::InternalEvent) -> WebRtcResult {
        Err(error())
    }
    fn quit(&mut self) {}
}
