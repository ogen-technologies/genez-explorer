//! Local transport cost with the real metadata and descriptor counts.
//! No GL context. One thread deliberately excludes scheduler and GPU latency.
//! cargo run --profile browser -p genez-gpu --example channel_bench
use genez_gpu::channel::{Channel, Packet};
use serde_json::json;
use std::{fs::File, io, time::Instant};

fn main() -> io::Result<()> {
    let (worker, host) = Channel::pair()?;
    let marker = File::open("/dev/null")?;
    let frame = Packet {
        header: json!({"event":"gpu_frame","id":3001,"tab":9,"epoch":1234,
            "frame_id":9876,"slot":2,"width":3440,"height":1440,"direct":true,
            "timings":[445,31,0,0,2]}),
        payload: vec![],
        fds: vec![marker.try_clone()?.into()],
    };
    let release = Packet {
        header: json!({"event":"gpu_release","tab":9,"epoch":1234,"slot":2,"frame_id":9876}),
        payload: vec![],
        fds: vec![marker.into()],
    };
    let round_trip = || -> io::Result<()> {
        for (sender, receiver, packet) in [(&worker, &host, &frame), (&host, &worker, &release)] {
            sender.send(packet)?;
            let received = receiver.recv()?;
            assert_eq!(received.fds.len(), 1);
            assert_eq!(received.header, packet.header);
            assert!(received.payload.is_empty());
        }
        Ok(())
    };
    for _ in 0..1000 {
        round_trip()?;
    }
    const BATCH: usize = 500;
    let mut costs = [0u128; 101];
    for cost in &mut costs {
        let start = Instant::now();
        for _ in 0..BATCH {
            round_trip()?;
        }
        *cost = start.elapsed().as_nanos() / BATCH as u128;
    }
    costs.sort_unstable();
    println!(
        "{}",
        json!({"round_trips":costs.len()*BATCH, "batch": BATCH,
        "median_ns":costs[50],"p95_ns":costs[95]})
    );
    Ok(())
}
