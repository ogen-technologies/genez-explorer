//! Integration of the negotiated image boundary with host frame reconstruction.
//! These tests need no EGL device, display server or permitted socketpair.
use super::*;
use genez_application::{FetchRequest, FetchResponse, PagePort};
use std::fs::File;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

fn image_message(packet: Packet) -> Result<WorkerMessage, String> {
    let credit = CpuCredit::new(7);
    credit.request(41);
    let layout = image::validate(&packet.header, packet.payload.len(), &packet.fds, &credit)?;
    Ok(image::message(packet, layout))
}

fn raw_header() -> Value {
    json!({"event":"frame_raw","id":41,"tab":7,"width":2,"height":1,
        "byte_len":8,"format":"rgba8"})
}

fn delta_header(frame_id: u64, base_id: Option<u64>, rects: Value, byte_len: usize) -> Value {
    json!({"event":"frame_delta","id":41,"tab":7,"width":2,"height":2,
        "frame_id":frame_id,"base_id":base_id,"byte_len":byte_len,"format":"rgba8","rects":rects})
}

/// A unique anonymous inode makes descriptor closure observable without racing
/// another parallel test that may reuse the same integer or open /dev/null.
struct DescriptorProbe {
    device: u64,
    inode: u64,
}
impl DescriptorProbe {
    fn open() -> (OwnedFd, Self) {
        let file = tempfile::tempfile().unwrap();
        let metadata = file.metadata().unwrap();
        (
            file.into(),
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            },
        )
    }
    fn live(&self) -> usize {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::metadata(entry.path()).ok())
            .filter(|metadata| metadata.dev() == self.device && metadata.ino() == self.inode)
            .count()
    }
}

fn rejects_and_closes(header: Value, payload: Vec<u8>, count: usize) {
    let (fds, probes): (Vec<_>, Vec<_>) = (0..count).map(|_| DescriptorProbe::open()).unzip();
    for probe in &probes {
        assert_eq!(probe.live(), 1);
    }
    assert!(image_message(Packet {
        header,
        payload,
        fds
    })
    .is_err());
    for probe in probes {
        assert_eq!(
            probe.live(),
            0,
            "Rejected packets must release every transferred descriptor"
        );
    }
}

#[test]
fn image_channel_admits_only_one_requested_cpu_body_on_the_selected_transport() {
    let image = CpuCredit::new(7);
    let legacy = CpuCredit::new(7);
    let header = raw_header();
    let attempt =
        |credit: &CpuCredit, value: &Value| image::validate(value, 8, &[], credit).is_ok();
    assert!(!attempt(&image, &header));
    image.request(41);
    assert!(!attempt(&legacy, &header));
    for (key, invalid) in [
        ("tab", json!(8)),
        ("id", json!(42)),
        ("id", json!(0)),
        ("id", json!("41")),
    ] {
        let mut value = header.clone();
        value[key] = invalid;
        assert!(!attempt(&image, &value));
    }
    assert!(image::validate(&header, RAW_FRAME_LIMIT, &[], &image).is_err());
    assert!(attempt(&image, &header));
    assert!(!attempt(&image, &header));

    let mut bytes = serde_json::to_vec(&header).unwrap();
    bytes.extend_from_slice(b"\n12345678");
    let mut input = bytes.as_slice();
    assert!(read_control(&mut input, None, |value| legacy.claim(value)).is_err());
    assert_eq!(input, b"12345678");
}

#[test]
fn image_channel_raw_pixels_move_without_copy_and_keep_capture_correlation() {
    let pixels = vec![10, 0, 7, 255, 0, 10, 255, 255];
    let allocation = pixels.as_ptr();
    let message = image_message(Packet {
        header: raw_header(),
        payload: pixels,
        fds: vec![],
    })
    .unwrap();
    assert_eq!(message.rgba.as_ref().unwrap().as_ptr(), allocation);
    assert_eq!(
        message.rgba.as_ref().unwrap(),
        &[10, 0, 7, 255, 0, 10, 255, 255]
    );
    assert!(message.fds.is_empty());
    let key = SessionKey {
        tab: 7,
        generation: 2,
    };
    validate_capture_response(&message.value, key, Some(41)).unwrap();
    assert!(validate_capture_response(&message.value, key, Some(42)).is_err());
    assert!(
        validate_capture_response(&message.value, SessionKey { tab: 8, ..key }, Some(41)).is_err()
    );
    assert!(validate_capture_response(&message.value, key, None).is_err());
}

#[test]
fn image_channel_delta_reconstruction_preserves_a_displayed_base_and_empty_updates() {
    let key = SessionKey {
        tab: 7,
        generation: 2,
    };
    let pool = FramePool::default();
    let mut frames = DeltaFrames::new(key);
    let initial = vec![1, 2, 3, 255, 10, 0, 5, 255, 7, 8, 9, 255, 0, 10, 11, 255];
    let packet = image_message(Packet {
        header: delta_header(1, None, json!([{"x":0,"y":0,"width":2,"height":2}]), 16),
        payload: initial.clone(),
        fds: vec![],
    })
    .unwrap();
    validate_capture_response(&packet.value, key, Some(41)).unwrap();
    let displayed = frames
        .apply(
            key,
            DeltaHeader::parse(&packet.value).unwrap(),
            packet.rgba.unwrap(),
            1,
            &pool,
        )
        .unwrap()
        .unwrap();
    let packet = image_message(Packet {
        header: delta_header(2, Some(1), json!([{"x":1,"y":0,"width":1,"height":1}]), 4),
        payload: vec![12, 0, 10, 255],
        fds: vec![],
    })
    .unwrap();
    let updated = frames
        .apply(
            key,
            DeltaHeader::parse(&packet.value).unwrap(),
            packet.rgba.unwrap(),
            2,
            &pool,
        )
        .unwrap()
        .unwrap();
    let mut expected = initial.clone();
    expected[4..8].copy_from_slice(&[12, 0, 10, 255]);
    assert_eq!(updated.rgba, expected);
    assert_eq!(
        displayed.rgba, initial,
        "A previously published frame must remain immutable"
    );
    let packet = image_message(Packet {
        header: delta_header(3, Some(2), json!([]), 0),
        payload: vec![],
        fds: vec![],
    })
    .unwrap();
    assert!(frames
        .apply(
            key,
            DeltaHeader::parse(&packet.value).unwrap(),
            packet.rgba.unwrap(),
            3,
            &pool
        )
        .unwrap()
        .is_none());
    assert_eq!(
        frames.frame_id(),
        Some(3),
        "Empty packets advance the wire base without publishing pixels"
    );
}

#[test]
fn image_channel_rejects_forged_raw_extents_and_closes_unexpected_rights() {
    let mut zero = raw_header();
    zero["width"] = json!(0);
    zero["byte_len"] = json!(0);
    rejects_and_closes(zero.clone(), vec![], 0);
    rejects_and_closes(zero, vec![], 1);
    for (field, value) in [
        ("width", json!(u64::MAX)),
        ("height", json!(4097)),
        ("byte_len", json!(u64::MAX)),
        ("format", json!("rgb24")),
    ] {
        let mut header = raw_header();
        header[field] = value;
        rejects_and_closes(header.clone(), vec![0; 8], 0);
        rejects_and_closes(header, vec![0; 8], 1);
    }
    let mut oversized = raw_header();
    oversized["width"] = json!(4096);
    oversized["height"] = json!(4096);
    oversized["byte_len"] = json!(4096_u64 * 4096 * 4);
    assert!(
        raw_frame_dimensions(&oversized).is_err(),
        "Oversized geometry must be refused before allocating pixels"
    );
    rejects_and_closes(oversized, vec![], 1);
    for length in [0, 7, 9] {
        rejects_and_closes(raw_header(), vec![0; length], 0);
    }
    rejects_and_closes(raw_header(), vec![0; 8], 1);
}

#[test]
fn image_channel_delta_bounds_are_checked_before_reconstruction_and_rights_are_closed() {
    let complete = delta_header(1, None, json!([{"x":0,"y":0,"width":2,"height":2}]), 16);
    rejects_and_closes(complete.clone(), vec![0; 15], 0);
    rejects_and_closes(complete.clone(), vec![0; 17], 0);
    rejects_and_closes(complete, vec![0; 16], 1);
    for header in [
        delta_header(2, Some(1), json!([{"x":2,"y":0,"width":1,"height":1}]), 4),
        delta_header(
            2,
            Some(1),
            json!([{"x":0,"y":0,"width":2,"height":1},{"x":1,"y":0,"width":1,"height":1}]),
            12,
        ),
        delta_header(1, None, json!([]), 0),
        delta_header(2, Some(2), json!([]), 0),
    ] {
        let bytes = header["byte_len"].as_u64().unwrap() as usize;
        rejects_and_closes(header.clone(), vec![0; bytes], 0);
        rejects_and_closes(header, vec![0; bytes], 1);
    }
}

#[test]
fn image_channel_gpu_packets_reject_fake_fences_and_unexpected_pixels() {
    let header = json!({"event":"gpu_frame","id":41,"tab":7,"epoch":5,"frame_id":9,
        "slot":2,"width":640,"height":480});
    let descriptor: OwnedFd = File::open("/dev/null").unwrap().into();
    assert!(image_message(Packet {
        header: header.clone(),
        payload: vec![],
        fds: vec![descriptor],
    })
    .is_err());
    rejects_and_closes(header.clone(), vec![], 1);
    rejects_and_closes(header.clone(), vec![], 0);
    rejects_and_closes(header.clone(), vec![], 2);
    rejects_and_closes(header, vec![0], 1);
    let busy = image_message(Packet {
        header: json!({"event":"gpu_busy","id":42,"tab":7,"epoch":5}),
        payload: vec![],
        fds: vec![],
    })
    .unwrap();
    assert!(busy.rgba.is_none() && busy.fds.is_empty());
    rejects_and_closes(json!({"event":"gpu_busy"}), vec![], 1);
    rejects_and_closes(json!({"event":"gpu_busy"}), vec![0], 0);
    rejects_and_closes(json!({"event":"pong","id":1}), vec![], 1);
}

struct Offline;
impl NetworkPort for Offline {
    fn fetch(&self, _: &FetchRequest) -> Result<FetchResponse, String> {
        Err("Network disabled for this transport integration fixture".into())
    }
}

#[cfg(not(feature = "production"))]
#[test]
fn legacy_worker_and_cpu_capture_survive_a_late_gpu_fallback() {
    run_legacy_worker();
}

#[cfg(feature = "production")]
#[test]
fn production_refuses_unverified_legacy_worker_before_navigation() {
    run_legacy_worker();
}

fn run_legacy_worker() {
    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join("legacy-worker");
    // Exercise the real actor and child reader/writer. Under the restricted
    // test environment socketpair returns EPERM, so this also covers the
    // actual compatibility fallback; on Ubuntu the legacy negotiation is used.
    std::fs::write(&executable, r#"#!/bin/sh
printf '{"event":"ready","protocol":3,"raw_frames":true}\n'
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%,*}
  id=${id%%\}*}
  case "$line" in
    *'"command":"open"'*)
      printf '{"event":"accepted","id":1}\n{"event":"load","tab":7,"status":"Complete"}\n{"event":"frame","tab":7}\n'
      ;;
    *'"command":"snapshot_raw"'*)
      printf '{"event":"gpu_fallback","tab":7,"reason":"Late retired pool failure"}\n'
      printf '{"event":"frame_raw","id":%s,"tab":7,"width":2,"height":1,"byte_len":8,"format":"rgba8"}\n' "$id"
      printf '\012\000\007\377\000\012\377\377'
      ;;
    *'"command":"evaluate"'*)
      printf '{"event":"evaluation","id":%s,"tab":7,"value":{"String":"legacy-responsive"}}\n' "$id"
      ;;
    *'"command":"ping"'*) printf '{"event":"pong","id":%s}\n' "$id" ;;
    *'"command":"shutdown"'*) exit 0 ;;
    *) printf '{"event":"accepted","id":%s}\n' "$id" ;;
  esac
done
"#).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let runtime =
        crate::pages::ServoPageRuntime::with_executable(executable, Arc::new(Offline)).unwrap();
    let key = SessionKey {
        tab: 7,
        generation: 7,
    };
    runtime.set_presented(Some(key.tab));
    let opened = runtime.open(PageOpen {
        key,
        url: "https://fixture.test/legacy-transport".parse().unwrap(),
        native_navigation: false,
        html: "<!doctype html><p>Legacy transport fixture</p>".into(),
        original_html: None,
        headers: vec![],
        settings: genez_domain::security::SecuritySettings::default(),
        width: 2,
        height: 1,
        local: false,
        cancelled: Arc::new(AtomicBool::new(false)),
    });
    if crate::worker_launcher::PRODUCTION {
        assert_eq!(opened.unwrap_err(), crate::worker_launcher::BLOCKED);
        return;
    }
    opened.unwrap();
    runtime
        .input(
            key,
            PageInput::Evaluate {
                script: "'legacy-responsive'".into(),
            },
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut received_frame = false;
    let mut received_evaluation = false;
    while !(received_frame && received_evaluation) {
        for event in runtime.poll() {
            match event {
                PageEvent::Frame { key: actual, frame } if actual == key => {
                    assert_eq!(frame.rgba, [10, 0, 7, 255, 0, 10, 255, 255]);
                    received_frame = true;
                }
                PageEvent::Evaluation { key: actual, value } if actual == key => {
                    assert!(value.contains("legacy-responsive"));
                    received_evaluation = true;
                }
                PageEvent::Error { message, .. } => {
                    panic!("Legacy fallback must remain usable: {message}")
                }
                _ => {}
            }
        }
        assert!(
            Instant::now() < deadline,
            "Legacy transport/input integration timed out"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    runtime.close(key);
    while runtime.active_sessions() > 0 {
        assert!(Instant::now() < deadline, "Legacy worker was not retired");
        std::thread::sleep(Duration::from_millis(2));
    }
}
