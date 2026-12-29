//! Validate before borrowing a frame or waiting for any binary payload.
use super::{raw_frame_dimensions, DeltaHeader, FramePool, WorkerMessage, RAW_FRAME_LIMIT};
use genez_gpu::channel::{Channel, Packet};
use serde_json::Value;
use std::{
    io,
    os::fd::{AsFd, OwnedFd},
    sync::atomic::{AtomicU64, Ordering},
};

/// One outstanding CPU snapshot per negotiated transport. A reply can claim
/// the allocation only once, even when the actor is busy processing inputs.
pub(super) struct CpuCredit {
    tab: u64,
    ticket: AtomicU64,
}

impl CpuCredit {
    pub(super) fn new(tab: u64) -> Self {
        Self {
            tab,
            ticket: AtomicU64::new(0),
        }
    }
    pub(super) fn request(&self, id: u64) {
        self.ticket.store(id, Ordering::Release);
    }
    pub(super) fn claim(&self, value: &Value) -> Result<(), String> {
        let id = identity(value, self.tab)?;
        self.ticket
            .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| "Capture CPU non sollicitée ou déjà reçue.".into())
    }
}

fn identity(value: &Value, tab: u64) -> Result<u64, String> {
    value
        .get("id")
        .and_then(Value::as_u64)
        .filter(|id| *id != 0 && value.get("tab").and_then(Value::as_u64) == Some(tab))
        .ok_or_else(|| "Identité de capture Servo invalide.".into())
}

pub(super) enum PixelLayout {
    Raw {
        width: u32,
        height: u32,
        size: usize,
    },
    Delta(DeltaHeader),
}

impl PixelLayout {
    pub(super) fn parse(value: &Value) -> Result<Option<Self>, String> {
        match value.get("event").and_then(Value::as_str) {
            Some("frame_raw") => {
                let (width, height, size) = raw_frame_dimensions(value)?;
                Ok(Some(Self::Raw {
                    width,
                    height,
                    size,
                }))
            }
            Some("frame_delta") => DeltaHeader::parse(value).map(Self::Delta).map(Some),
            _ => Ok(None),
        }
    }

    pub(super) fn size(&self) -> usize {
        match self {
            Self::Raw { size, .. } => *size,
            Self::Delta(header) => header.byte_len,
        }
    }

    pub(super) fn reuse(&self, pool: &FramePool) -> Option<Vec<u8>> {
        // A patch must leave full-size allocations for reconstruction.
        if matches!(self, Self::Delta(header) if header.base_id.is_some()) {
            None
        } else {
            pool.take(self.size())
        }
    }
}

pub(super) fn validate(
    value: &Value,
    size: usize,
    fds: &[OwnedFd],
    credit: &CpuCredit,
) -> Result<Option<PixelLayout>, String> {
    if let Some(layout) = PixelLayout::parse(value)? {
        if size != layout.size() || !fds.is_empty() {
            return Err("Contenu de capture CPU incohérent.".into());
        }
        credit.claim(value)?;
        return Ok(Some(layout));
    }
    identity(value, credit.tab)?;
    if size != 0 || value.get("epoch").and_then(Value::as_u64).unwrap_or(0) == 0 {
        return Err("Enveloppe de capture GPU invalide.".into());
    }
    match (value.get("event").and_then(Value::as_str), fds) {
        (Some("gpu_frame"), [fence]) => {
            genez_gpu::validate_sync_file(fence.as_fd())
                .map_err(|_| "Synchronisation GPU invalide.")?;
        }
        (Some("gpu_busy"), []) => {}
        _ => return Err("Événement ou descripteurs du canal d’images invalides.".into()),
    }
    Ok(None)
}

pub(super) fn message(packet: Packet, layout: Option<PixelLayout>) -> WorkerMessage {
    WorkerMessage {
        received_at: std::time::Instant::now(),
        value: packet.header,
        rgba: layout.is_some().then_some(packet.payload),
        layout,
        fds: packet.fds,
    }
}

pub(super) fn receive(
    socket: &Channel,
    pool: &FramePool,
    credit: &CpuCredit,
) -> Result<WorkerMessage, String> {
    let mut layout = None;
    // At most 16 damage rectangles plus a fixed set of timing counters.
    let packet = socket
        .recv_checked(4096, RAW_FRAME_LIMIT, 1, |value, size, fds| {
            layout = validate(value, size, fds, credit)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            Ok(layout.as_ref().and_then(|layout| layout.reuse(pool)))
        })
        .map_err(|error| format!("Canal d’images Servo interrompu ({error})."))?;
    Ok(message(packet, layout))
}
