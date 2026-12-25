//! Typed outbound messages keep fences out of JSON and move them only once.
//! Serialization runs on the bounded writer thread, never on the GL owner.
use super::{invalid, Channel};
use crate::{SurfaceDescriptor, MAX_SLOTS};
use serde::Serialize;
use std::{io, os::fd::OwnedFd, sync::Arc};

#[derive(Debug, Serialize)]
#[serde(tag = "event")]
pub enum GpuResponse {
    #[serde(rename = "gpu_busy")]
    Busy { id: u64, tab: u64, epoch: u64 },
    #[serde(rename = "gpu_frame")]
    Frame {
        id: u64,
        tab: u64,
        epoch: u64,
        frame_id: u64,
        slot: usize,
        width: u32,
        height: u32,
        direct: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        timings: Option<[u64; 5]>,
        #[serde(skip)]
        fence: OwnedFd,
    },
}

impl GpuResponse {
    pub fn write(&self, channel: &Channel) -> io::Result<()> {
        match self {
            Self::Busy { .. } => channel.send_parts(self, &[], &[]),
            Self::Frame { fence, .. } => channel.send_frame(self, &[], std::slice::from_ref(fence)),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "event")]
pub enum GpuCommand {
    #[serde(rename = "gpu_pool")]
    Pool {
        tab: u64,
        epoch: u64,
        surfaces: Vec<SurfaceDescriptor>,
        #[serde(skip)]
        planes: Vec<Arc<OwnedFd>>,
    },
    #[serde(rename = "gpu_release")]
    Release {
        tab: u64,
        epoch: u64,
        slot: u8,
        frame_id: u64,
        #[serde(skip)]
        fence: OwnedFd,
    },
    #[serde(rename = "gpu_retire_pool")]
    Retire { tab: u64, epoch: u64 },
}

impl GpuCommand {
    pub fn write(&self, channel: &Channel) -> io::Result<()> {
        match self {
            Self::Pool {
                surfaces, planes, ..
            } => {
                if surfaces.len() != MAX_SLOTS || planes.len() != MAX_SLOTS {
                    return Err(invalid("Incomplete GPU pool"));
                }
                channel.send_frame(self, &[], planes)
            }
            Self::Release { fence, .. } => {
                channel.send_frame(self, &[], std::slice::from_ref(fence))
            }
            Self::Retire { .. } => channel.send_parts(self, &[], &[]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn surface_headers_keep_v1_fields_and_never_serialize_raw_fds() {
        let marker = || std::fs::File::open("/dev/null").unwrap().into();
        let mut frame = GpuResponse::Frame {
            id: 1,
            tab: 2,
            epoch: 3,
            frame_id: 4,
            slot: 1,
            width: 640,
            height: 480,
            direct: true,
            timings: None,
            fence: marker(),
        };
        let mut expected = json!({"event":"gpu_frame","id":1,"tab":2,"epoch":3,"frame_id":4,"slot":1,"width":640,"height":480,"direct":true});
        assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
        if let GpuResponse::Frame { timings, .. } = &mut frame {
            *timings = Some([1, 2, 3, 4, 5]);
        }
        expected["timings"] = json!([1, 2, 3, 4, 5]);
        assert_eq!(serde_json::to_value(&frame).unwrap(), expected);
        let release = GpuCommand::Release {
            tab: 2,
            epoch: 3,
            slot: 1,
            frame_id: 4,
            fence: marker(),
        };
        assert_eq!(
            serde_json::to_value(release).unwrap(),
            json!({"event":"gpu_release","tab":2,"epoch":3,"slot":1,"frame_id":4})
        );
        assert_eq!(
            serde_json::to_value(GpuCommand::Retire { tab: 2, epoch: 3 }).unwrap(),
            json!({"event":"gpu_retire_pool","tab":2,"epoch":3})
        );
        assert_eq!(
            serde_json::to_value(GpuResponse::Busy {
                id: 1,
                tab: 2,
                epoch: 3
            })
            .unwrap(),
            json!({"event":"gpu_busy","id":1,"tab":2,"epoch":3})
        );
    }
}
