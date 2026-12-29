//! The Linux native boundary for shared page surfaces. Steady-state presentation
//! performs no pixel readback; startup has one explicit synthetic 1 KiB probe.
//! EGL, GL, GBM and descriptor operations stay in this crate.
//! Unsupported libraries/drivers return errors so callers retain their CPU path.
use serde::{Deserialize, Serialize};

pub mod channel;
mod fence_watch;
mod sync_file;
pub use sync_file::validate_sync_file;
mod ffi;
pub use fence_watch::FenceWatch;
mod native;
pub use native::{
    device_id, fence_ready, release_unused_render_memory, Allocator, Context, DisplayLease,
    ImportedSurface, Surface,
};

pub const MAX_SLOTS: usize = 3;
pub const MAX_DIMENSION: u32 = 4096;
pub const MAX_PIXELS: u64 = 8_388_608;
pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId {
    pub major: u32,
    pub minor: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FormatModifier {
    pub format: u32,
    pub modifier: u64,
}

/// The first implementation admits exactly one RGB plane per buffer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDescriptor {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
}
impl SurfaceDescriptor {
    pub fn validate(&self) -> Result<(), String> {
        validate_size(self.width, self.height)?;
        if !matches!(self.format, DRM_FORMAT_ABGR8888 | DRM_FORMAT_ARGB8888)
            || self.stride < self.width.saturating_mul(4)
            || self.stride > MAX_DIMENSION * 8
            || self.offset > 16 * 1024 * 1024
            || self.modifier == 0x00ff_ffff_ffff_ffff
        {
            return Err("Unsupported or malformed single-plane GPU surface".into());
        }
        self.byte_extent()?;
        Ok(())
    }
    pub fn byte_extent(&self) -> Result<u64, String> {
        u64::from(self.offset)
            .checked_add(u64::from(self.stride) * u64::from(self.height.saturating_sub(1)))
            .and_then(|value| value.checked_add(u64::from(self.width) * 4))
            .filter(|value| *value <= 160 * 1024 * 1024)
            .ok_or_else(|| "GPU surface byte extent exceeds its bound".into())
    }
    pub fn format_modifier(&self) -> FormatModifier {
        FormatModifier {
            format: self.format,
            modifier: self.modifier,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub device: DeviceId,
    pub render_node: std::path::PathBuf,
    pub renderer: String,
    pub formats: Vec<FormatModifier>,
    pub native_fences: bool,
}

/// Coordinates and clip are physical pixels from the top-left of the viewport.
#[derive(Clone, Copy, Debug)]
pub struct DrawParams {
    pub viewport: [u32; 2],
    pub rect: [f32; 4],
    pub clip: [i32; 4],
    /// Clockwise-independent order: north-west, north-east, south-west, south-east.
    pub clip_corner_radius: [f32; 4],
    pub flip_y: bool,
    pub opacity: f32,
    pub blur_radius: f32,
}
impl DrawParams {
    pub fn validate(self) -> Result<(), String> {
        if self.viewport.contains(&0)
            || self.viewport.iter().any(|value| *value > 32_768)
            || !self.rect.iter().all(|value| value.is_finite())
            || self.rect[2] <= 0.0
            || self.rect[3] <= 0.0
            || self.clip[2] < 0
            || self.clip[3] < 0
            || self
                .clip_corner_radius
                .iter()
                .any(|radius| !radius.is_finite() || !(0.0..=64.0).contains(radius))
            || !self.opacity.is_finite()
            || !(0.0..=1.0).contains(&self.opacity)
            || !self.blur_radius.is_finite()
            || !(0.0..=32.0).contains(&self.blur_radius)
        {
            return Err("Invalid GPU draw coordinates or opacity".into());
        }
        Ok(())
    }
}

pub fn validate_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0
        || height == 0
        || width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        Err("GPU surface dimensions exceed 4096 per side or 8,388,608 pixels".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptors_reject_unsupported_planes_extents_and_implicit_modifiers() {
        let base = SurfaceDescriptor {
            width: 3840,
            height: 2160,
            format: DRM_FORMAT_ABGR8888,
            modifier: 0,
            stride: 15360,
            offset: 0,
        };
        assert!(base.validate().is_ok());
        assert_eq!(base.byte_extent().unwrap(), 3840 * 2160 * 4);
        for malformed in [
            SurfaceDescriptor {
                width: 0,
                ..base.clone()
            },
            SurfaceDescriptor {
                stride: 12,
                ..base.clone()
            },
            SurfaceDescriptor {
                format: u32::from_le_bytes(*b"NV12"),
                ..base.clone()
            },
            SurfaceDescriptor {
                modifier: 0x00ff_ffff_ffff_ffff,
                ..base.clone()
            },
            SurfaceDescriptor {
                offset: u32::MAX,
                ..base.clone()
            },
        ] {
            assert!(malformed.validate().is_err());
        }
    }
    #[test]
    fn drawing_rejects_nan_and_unbounded_filter_work() {
        let base = DrawParams {
            viewport: [1920, 1080],
            rect: [0.0, 0.0, 1920.0, 1080.0],
            clip: [0, 0, 1920, 1080],
            clip_corner_radius: [0.; 4],
            flip_y: true,
            opacity: 1.0,
            blur_radius: 0.0,
        };
        assert!(base.validate().is_ok());
        assert!(DrawParams {
            blur_radius: f32::NAN,
            ..base
        }
        .validate()
        .is_err());
        assert!(DrawParams {
            blur_radius: 1000.0,
            ..base
        }
        .validate()
        .is_err());
    }
}
