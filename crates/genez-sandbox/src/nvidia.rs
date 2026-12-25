//! The proprietary GBM loader reopens its render node during eglInitialize.
//! Pin the selected device inodes before installing temporary Landlock rules.
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

pub(super) const LOADER: &str = "/usr/share/egl/egl_external_platform.d";
pub(super) const GBM: &str = "15_nvidia_gbm.json";

fn device(path: &str, major: u32, minor: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.file_type().is_char_device()
        || libc::major(meta.rdev()) != major
        || libc::minor(meta.rdev()) != minor
    {
        return Err(io::Error::other("Périphérique graphique inattendu."));
    }
    Ok(file)
}

fn nvidia_minor(info: &str, pci: &str) -> Option<u8> {
    let field = |key| {
        info.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name == key).then(|| value.trim())
        })
    };
    if field("Bus Location")? != pci {
        return None;
    }
    // Minors 254 and 255 are reserved for modeset and control.
    let number = field("Device Minor")?;
    number
        .parse::<u8>()
        .ok()
        .filter(|n| *n < 254 && n.to_string() == number)
}

pub(super) struct Nodes {
    pub render: File,
    pub control: File,
    pub gpu: File,
}

pub(super) fn nodes(root: &Path, minor: u8) -> Option<Nodes> {
    let gpu = root.join("device").canonicalize().ok()?;
    if fs::read_to_string(gpu.join("vendor")).ok()?.trim() != "0x10de"
        || gpu.join("driver").canonicalize().ok()?.file_name()? != "nvidia"
    {
        return None;
    }
    let pci = gpu.file_name()?.to_str()?;
    let info = fs::read_to_string(
        Path::new("/proc/driver/nvidia/gpus")
            .join(pci)
            .join("information"),
    )
    .ok()?;
    let index = nvidia_minor(&info, pci)?;
    Some(Nodes {
        render: device(&format!("/dev/dri/renderD{minor}"), 226, minor.into()).ok()?,
        control: device("/dev/nvidiactl", 195, 255).ok()?,
        gpu: device(&format!("/dev/nvidia{index}"), 195, index.into()).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matching_pci_device_with_canonical_minor() {
        let pci = "0000:01:00.0";
        let info = |minor| format!("Bus Location: \t {pci}\nDevice Minor:  {minor}\n");
        assert_eq!(nvidia_minor(&info("0"), pci), Some(0));
        assert_eq!(nvidia_minor(&info("2"), pci), Some(2));
        assert_eq!(nvidia_minor(&info("0"), "0000:02:00.0"), None);
        for bad in ["254", "255", "256", "+1", "00", "../0", ""] {
            assert_eq!(nvidia_minor(&info(bad), pci), None);
        }
        assert!(device("/dev/null", 195, 0).is_err());
        assert!(device("/etc/passwd", 195, 0).is_err());
    }
}
