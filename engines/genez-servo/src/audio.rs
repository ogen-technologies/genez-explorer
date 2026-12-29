//! An isolated, bounded channel for output requests, never for encoded media.
use genez_gpu::channel::Channel;
use std::{
    io,
    os::fd::OwnedFd,
    sync::{Mutex, OnceLock},
    time::Duration,
};

static HOST: OnceLock<Mutex<Channel>> = OnceLock::new();
const UNAVAILABLE: &str = "Sortie PCM du navigateur indisponible.";

pub fn install() -> io::Result<()> {
    let Some(channel) = Channel::from_inherited_env("GENEZ_AUDIO_FD")? else {
        if genez_sandbox::PRODUCTION {
            return Err(io::Error::other(UNAVAILABLE));
        }
        return Ok(());
    };
    channel.set_read_timeout(Some(Duration::from_secs(2)))?;
    channel.set_write_timeout(Some(Duration::from_secs(2)))?;
    HOST.set(Mutex::new(channel))
        .map_err(|_| io::Error::other(UNAVAILABLE))?;
    genez_media_gstreamer::install_pcm_output(open).map_err(io::Error::other)
}

fn open() -> Result<OwnedFd, String> {
    let host = HOST
        .get()
        .ok_or(UNAVAILABLE)?
        .lock()
        .map_err(|_| UNAVAILABLE)?;
    let result = host
        .send_parts(&serde_json::json!({"open":"pcm"}), &[], &[])
        .and_then(|_| host.recv_bounded(64, 0, 1));
    let mut packet = result.map_err(|_| {
        let _ = host.shutdown();
        UNAVAILABLE
    })?;
    if packet.header != serde_json::json!({"pcm":true}) {
        return Err(UNAVAILABLE.into());
    }
    packet.fds.pop().ok_or_else(|| UNAVAILABLE.into())
}
