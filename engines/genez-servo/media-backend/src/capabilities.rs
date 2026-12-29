#![forbid(unsafe_code)]
//! Container and codec checks against the real, installed GStreamer registry.
use crate::ffi::Api;
use servo_media::SupportsMediaType;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MP3: &str = "audio/mpeg,mpegversion=(int)1,layer=(int)3";
const AAC: &str = "audio/mpeg,mpegversion=(int)4";
const OPUS: &str = "audio/x-opus";
const VORBIS: &str = "audio/x-vorbis";
const FLAC: &str = "audio/x-flac";
const VP8: &str = "video/x-vp8";
const VP9: &str = "video/x-vp9";
const AV1: &str = "video/x-av1";
const AVC: &str = "video/x-h264";
const HEVC: &str = "video/x-h265";
const THEORA: &str = "video/x-theora";

pub(crate) fn can_play_type(api: &Api, media_type: &str) -> SupportsMediaType {
    static DECODERS: OnceLock<Mutex<HashMap<&'static str, bool>>> = OnceLock::new();
    classify(
        media_type,
        |name| api.has_factory(name),
        |caps| {
            let mut cache = DECODERS
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *cache.entry(caps).or_insert_with(|| api.has_decoder(caps))
        },
    )
}

fn classify(
    media_type: &str,
    factory: impl Fn(&str) -> bool,
    decoder: impl Fn(&'static str) -> bool,
) -> SupportsMediaType {
    if media_type.len() > 2048 || !media_type.is_ascii() {
        return SupportsMediaType::No;
    }
    let mut parts = media_type.split(';');
    let kind = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let mut codecs = None;
    for parameter in parts {
        let Some((name, value)) = parameter.trim().split_once('=') else {
            return SupportsMediaType::No;
        };
        if !name.trim().eq_ignore_ascii_case("codecs") {
            continue;
        }
        if codecs.is_some() {
            return SupportsMediaType::No;
        }
        let value = value.trim();
        let value = if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
            &value[1..value.len() - 1]
        } else if value.contains('"') {
            return SupportsMediaType::No;
        } else {
            value
        };
        let values: Vec<_> = value.split(',').map(str::trim).collect();
        if values.is_empty() || values.len() > 8 || values.iter().any(|value| value.is_empty()) {
            return SupportsMediaType::No;
        }
        codecs = Some(values);
    }
    let (container, candidates): (bool, &[&'static str]) = match kind.as_str() {
        "audio/wav" | "audio/x-wav" | "audio/wave" => (factory("wavparse"), &[]),
        "audio/mpeg" | "audio/mp3" => (true, &[MP3]),
        "audio/aac" | "audio/aacp" => (factory("aacparse"), &[AAC]),
        "audio/flac" | "audio/x-flac" => (true, &[FLAC]),
        "audio/ogg" | "application/ogg" => (factory("oggdemux"), &[OPUS, VORBIS, FLAC]),
        "video/ogg" => (factory("oggdemux"), &[THEORA]),
        "audio/webm" => (factory("matroskademux"), &[OPUS, VORBIS]),
        "video/webm" => (factory("matroskademux"), &[VP8, VP9, AV1]),
        "audio/mp4" | "audio/x-m4a" => (factory("qtdemux"), &[AAC, MP3, OPUS, FLAC]),
        "video/mp4" => (factory("qtdemux"), &[AVC, HEVC, AV1]),
        _ => return SupportsMediaType::No,
    };
    if !container {
        return SupportsMediaType::No;
    }
    if let Some(codecs) = codecs {
        for codec in codecs {
            if matches!(kind.as_str(), "audio/wav" | "audio/x-wav" | "audio/wave") {
                if !matches!(codec, "1" | "pcm") {
                    return SupportsMediaType::No;
                }
                continue;
            }
            let Some(caps) = codec_caps(codec) else {
                return SupportsMediaType::No;
            };
            if !codec_allowed(&kind, caps) || !decoder(caps) {
                return SupportsMediaType::No;
            }
        }
    } else if !candidates.is_empty() && !candidates.iter().any(|caps| decoder(caps)) {
        return SupportsMediaType::No;
    }
    // Decoder pad templates are capabilities, not a successful decode of a
    // particular profile/level/bitstream. Keep the conservative HTML result.
    SupportsMediaType::Maybe
}

fn codec_caps(codec: &str) -> Option<&'static str> {
    if codec.len() > 128
        || !codec
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return None;
    }
    let codec = codec.to_ascii_lowercase();
    Some(match codec.as_str() {
        "vp8" | "vp8.0" => VP8,
        "vp9" | "vp9.0" => VP9,
        "av1" => AV1,
        "avc1" | "avc3" => AVC,
        "hev1" | "hvc1" => HEVC,
        "opus" => OPUS,
        "vorbis" => VORBIS,
        "flac" => FLAC,
        "theora" => THEORA,
        "mp3" | "mp4a.69" | "mp4a.6b" => MP3,
        "mp4a.40.2" | "mp4a.40.5" | "mp4a.40.29" => AAC,
        _ if codec.starts_with("avc1.") || codec.starts_with("avc3.") => {
            let profile = codec.split_once('.')?.1;
            if profile.len() != 6 || !profile.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            AVC
        }
        _ if codec.starts_with("vp09.") => {
            let values: Vec<_> = codec.split('.').collect();
            if !matches!(values.len(), 4 | 9)
                || values[1..]
                    .iter()
                    .any(|part| part.len() != 2 || !part.bytes().all(|byte| byte.is_ascii_digit()))
                || !matches!(values[1], "00" | "01" | "02" | "03")
                || !matches!(values[3], "08" | "10" | "12")
            {
                return None;
            }
            VP9
        }
        _ if codec.starts_with("av01.") => {
            let values: Vec<_> = codec.split('.').collect();
            if !matches!(values.len(), 4 | 10)
                || !matches!(values[1], "0" | "1" | "2")
                || values[2].len() != 3
                || !values[2][..2].bytes().all(|byte| byte.is_ascii_digit())
                || !matches!(values[2].as_bytes()[2], b'm' | b'h')
                || !matches!(values[3], "08" | "10" | "12")
            {
                return None;
            }
            AV1
        }
        _ => return None,
    })
}

fn codec_allowed(kind: &str, caps: &str) -> bool {
    match kind {
        "audio/mpeg" | "audio/mp3" => caps == MP3,
        "audio/aac" | "audio/aacp" => caps == AAC,
        "audio/flac" | "audio/x-flac" => caps == FLAC,
        "audio/ogg" | "application/ogg" => matches!(caps, OPUS | VORBIS | FLAC | THEORA),
        "video/ogg" => matches!(caps, OPUS | VORBIS | FLAC | THEORA),
        "audio/webm" => matches!(caps, OPUS | VORBIS),
        "video/webm" => matches!(caps, VP8 | VP9 | AV1 | OPUS | VORBIS),
        "audio/mp4" | "audio/x-m4a" => matches!(caps, AAC | MP3 | OPUS | FLAC),
        "video/mp4" => matches!(caps, AVC | HEVC | AV1 | AAC | MP3 | OPUS | FLAC),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_do_not_claim_an_unavailable_decoder_or_codec() {
        assert_eq!(
            classify("video/webm", |_| true, |_| false),
            SupportsMediaType::No
        );
        assert_eq!(
            classify("video/webm; codecs=vp8", |_| true, |caps| caps == VP8),
            SupportsMediaType::Maybe
        );
        assert_eq!(
            classify(
                "video/webm; codecs=\"vp8,opus\"",
                |_| true,
                |caps| caps == VP8
            ),
            SupportsMediaType::No
        );
        assert_eq!(
            classify("video/mp4; codecs=\"madeup\"", |_| true, |_| true),
            SupportsMediaType::No
        );
        assert_eq!(
            classify("video/webm; codecs=\"avc1.42e01e\"", |_| true, |_| true),
            SupportsMediaType::No
        );
        assert_eq!(
            classify(
                "video/mp4; codecs=\"avc1.42e01e,mp4a.40.2\"",
                |_| true,
                |_| true
            ),
            SupportsMediaType::Maybe
        );
        assert_eq!(
            classify("video/webm", |_| false, |_| true),
            SupportsMediaType::No
        );
    }

    #[test]
    fn codec_parameters_are_bounded_and_malformed_values_fail_closed() {
        for input in [
            "audio/wav;codecs=\"\"",
            "video/webm;codecs=vp8;codecs=vp8",
            "video/webm;codecs=\"vp8",
            "video/mp4;codecs=avc1.xyz",
            "video/webm;codecs=vp09.99.10.08",
            "video/mp4;codecs=av01.0.xxm.08",
        ] {
            assert_eq!(
                classify(input, |_| true, |_| true),
                SupportsMediaType::No,
                "{input}"
            );
        }
        assert_eq!(codec_caps("vp09.00.10.08"), Some(VP9));
        assert_eq!(codec_caps("av01.0.04M.08"), Some(AV1));
        assert_eq!(
            classify(&"x".repeat(4096), |_| true, |_| true),
            SupportsMediaType::No
        );
        assert_eq!(
            classify("audio/wav", |name| name == "wavparse", |_| false),
            SupportsMediaType::Maybe
        );
    }
}
