//! Actor-owned bounded shared-image pools. No GL work runs in this actor.
use crate::{
    gpu_presentation::{GpuHostDevice, SharedGpuImage, SurfaceId, SurfaceRelease},
    pages::InputMailbox,
};
use genez_application::{PageExternalFrame, PageSurface, SessionKey};
use genez_gpu::{
    channel::{GpuCommand, WriteSignal},
    Allocator, FormatModifier, Surface, MAX_SLOTS,
};
use serde_json::Value;
use std::time::{Duration, Instant};
use std::{
    collections::VecDeque,
    os::fd::OwnedFd,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc,
    },
};

const MAX_GPU_BYTES: u64 = 192 * 1024 * 1024;
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

struct Pool {
    epoch: u64,
    lifetime: Arc<()>,
    surfaces: Vec<Surface>,
    planes: Vec<Arc<OwnedFd>>,
    frames: [Option<u64>; MAX_SLOTS],
    ready: bool,
    retiring: bool,
    bytes: u64,
    _allocation: crate::frame_pool::GpuReservation,
    sent: Instant,
}
pub(crate) struct GpuSession {
    key: SessionKey,
    allocator: Allocator,
    formats: Vec<FormatModifier>,
    pools: Vec<Pool>,
    outgoing: SyncSender<GpuCommand>,
    waiting: WriteSignal,
    pending: VecDeque<GpuCommand>,
    release: SyncSender<SurfaceRelease>,
    releases: Receiver<SurfaceRelease>,
    last_frame: u64,
    desired: (u32, u32),
    invalidated: bool,
    budget: Arc<crate::frame_pool::RenderMemoryBudget>,
}
impl GpuSession {
    pub(crate) fn new(
        key: SessionKey,
        device: GpuHostDevice,
        budget: Arc<crate::frame_pool::RenderMemoryBudget>,
        worker_formats: Vec<FormatModifier>,
        outgoing: SyncSender<GpuCommand>,
        waiting: WriteSignal,
        desired: (u32, u32),
    ) -> Result<Self, String> {
        let formats = device
            .formats
            .into_iter()
            .filter(|format| worker_formats.contains(format))
            .take(128)
            .collect::<Vec<_>>();
        if formats.is_empty() {
            return Err("Aucun format de surface commun aux deux contextes GPU.".into());
        }
        let (release, releases) = mpsc::sync_channel(8);
        Ok(Self {
            key,
            budget,
            allocator: Allocator::new(device.render_node)?,
            formats,
            pools: Vec::new(),
            outgoing,
            waiting,
            pending: VecDeque::new(),
            release,
            releases,
            last_frame: 0,
            desired,
            invalidated: true,
        })
    }
    pub(crate) fn epoch(&self) -> u64 {
        self.pools.last().map_or(0, |pool| pool.epoch)
    }
    pub(crate) fn owns_epoch(&self, epoch: u64) -> bool {
        self.pools.iter().any(|pool| pool.epoch == epoch)
    }
    pub(crate) fn waiting_for_pool(&self) -> bool {
        self.pools.iter().any(|pool| !pool.ready)
    }
    pub(crate) fn is_drained(&self) -> bool {
        self.pools.is_empty() && self.pending.is_empty()
    }
    pub(crate) fn resize(&mut self, width: u32, height: u32) {
        if self.desired != (width, height) {
            self.desired = (width, height);
            self.invalidated = true;
        }
    }
    pub(crate) fn invalidate(&mut self) {
        self.invalidated = true;
    }
    fn queue(&mut self, packet: GpuCommand) -> Result<(), String> {
        if self.pending.len() >= 8 {
            return Err("File de présentation GPU saturée.".into());
        }
        self.pending.push_back(packet);
        self.flush()
    }
    fn flush(&mut self) -> Result<(), String> {
        while let Some(packet) = self.pending.pop_front() {
            match self.waiting.try_send(&self.outgoing, packet) {
                Ok(()) => {}
                Err(TrySendError::Full(packet)) => {
                    self.pending.push_front(packet);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    return Err("Canal de présentation GPU fermé.".into())
                }
            }
        }
        Ok(())
    }
    pub(crate) fn update(&mut self, presented: bool, allow_allocate: bool) -> Result<(), String> {
        while let Ok(release) = self.releases.try_recv() {
            let Some(pool) = self
                .pools
                .iter_mut()
                .find(|pool| pool.epoch == release.epoch)
            else {
                continue;
            };
            let Some(slot) = pool.frames.get_mut(release.slot as usize) else {
                return Err("Indice de surface GPU invalide.".into());
            };
            if *slot != Some(release.frame_id) {
                continue;
            }
            let fence = release
                .fence
                .ok_or("Une surface GPU consommée a été abandonnée sans fence de libération.")?;
            *slot = None;
            self.queue(GpuCommand::Release {
                tab: self.key.tab,
                epoch: release.epoch,
                slot: release.slot,
                frame_id: release.frame_id,
                fence,
            })?;
        }
        self.flush()?;
        let import_expired = self
            .pools
            .iter()
            .any(|pool| !pool.ready && pool.sent.elapsed() > Duration::from_secs(5));
        if !presented {
            let epochs = self
                .pools
                .iter_mut()
                .filter(|pool| !pool.retiring)
                .map(|pool| {
                    pool.retiring = true;
                    pool.epoch
                })
                .collect::<Vec<_>>();
            for epoch in epochs {
                self.queue(GpuCommand::Retire {
                    tab: self.key.tab,
                    epoch,
                })?;
            }
            self.invalidated = true;
            // Even an expired import must enqueue retirement before reporting
            // its failure; fallback keeps this session alive to drain releases.
            self.flush()?;
            if import_expired {
                return Err("Import des surfaces GPU non confirmé après cinq secondes.".into());
            }
            return Ok(());
        }
        if import_expired {
            return Err("Import des surfaces GPU non confirmé après cinq secondes.".into());
        }
        if !allow_allocate {
            return Ok(());
        }
        if !self.invalidated {
            return Ok(());
        }
        // A newly allocated pool replaces its predecessor, which the worker
        // retires only after all release fences. Retain host BOs until its ACK.
        if self.pools.len() >= 2 {
            let retire = self.pools.iter_mut().find(|pool| !pool.retiring);
            if let Some(pool) = retire {
                let epoch = pool.epoch;
                pool.retiring = true;
                self.queue(GpuCommand::Retire {
                    tab: self.key.tab,
                    epoch,
                })?;
            }
            return Ok(());
        }
        let (width, height) = self.desired;
        genez_gpu::validate_size(width, height)?;
        if u64::from(width) * u64::from(height) * 4 * 3 > 96 * 1024 * 1024 {
            return Err("Un pool GPU dépasse 96 Mio.".into());
        }
        let mut reservation = self
            .budget
            .gpu_pool()
            .ok_or("Limite globale des surfaces GPU atteinte.")?;
        let mut last_error = String::from("Allocation GPU indisponible.");
        let mut selected = None;
        for format in self.formats.iter().take(32) {
            let surfaces = (0..MAX_SLOTS)
                .map(|_| self.allocator.allocate(width, height, *format))
                .collect::<Result<Vec<_>, _>>();
            match surfaces {
                Ok(surfaces) => {
                    selected = Some(surfaces);
                    break;
                }
                Err(error) => last_error = error,
            }
        }
        let surfaces = selected.ok_or(last_error)?;
        let bytes = surfaces.iter().try_fold(0_u64, |total, surface| {
            Ok::<_, String>(total + surface.descriptor().byte_extent()?)
        })?;
        if bytes > 96 * 1024 * 1024
            || bytes + self.pools.iter().map(|pool| pool.bytes).sum::<u64>() > MAX_GPU_BYTES
        {
            return Err("Budget de surfaces GPU supérieur à 192 Mio.".into());
        }
        let epoch = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed);
        if epoch == 0 || epoch == u64::MAX {
            return Err("Identités de surface GPU épuisées.".into());
        }
        let planes = surfaces
            .iter()
            .map(Surface::export_fd)
            .map(|fd| fd.map(Arc::new))
            .collect::<Result<Vec<_>, _>>()?;
        let command = GpuCommand::Pool {
            tab: self.key.tab,
            epoch,
            surfaces: surfaces.iter().map(|s| s.descriptor().clone()).collect(),
            // The bounded writer shares the exported planes until sendmsg.
            planes: planes.clone(),
        };
        if let Some(previous) = self.pools.last_mut() {
            previous.retiring = true;
        }
        reservation.shrink(bytes as usize);
        self.pools.push(Pool {
            _allocation: reservation,
            epoch,
            lifetime: Arc::new(()),
            surfaces,
            planes,
            frames: [None; MAX_SLOTS],
            ready: false,
            retiring: false,
            bytes,
            sent: Instant::now(),
        });
        self.queue(command)?;
        self.invalidated = false;
        Ok(())
    }
    pub(crate) fn pool_ready(&mut self, epoch: u64) -> Result<(), String> {
        let pool = self
            .pools
            .iter_mut()
            .find(|pool| pool.epoch == epoch)
            .ok_or("Confirmation d’un pool GPU inconnu.")?;
        pool.ready = true;
        Ok(())
    }
    pub(crate) fn pool_retired(&mut self, epoch: u64) -> Result<(), String> {
        if let Some(index) = self.pools.iter().position(|pool| pool.epoch == epoch) {
            if self.pools[index].frames.iter().any(Option::is_some) {
                return Err("Pool GPU retiré alors qu’une image reste affichée.".into());
            }
            self.pools.remove(index);
        }
        Ok(())
    }
    pub(crate) fn can_capture(&self) -> bool {
        !self.invalidated
            && self.pending.is_empty()
            && self.pools.last().is_some_and(|pool| {
                pool.ready && !pool.retiring && pool.frames.iter().any(Option::is_none)
            })
    }
    pub(crate) fn frame(
        &mut self,
        value: &Value,
        mut fds: Vec<OwnedFd>,
        revision: u64,
        input: &Arc<InputMailbox>,
    ) -> Result<PageSurface, String> {
        let number = |name| {
            value
                .get(name)
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("Champ GPU absent : {name}"))
        };
        let epoch = number("epoch")?;
        let frame_id = number("frame_id")?;
        let slot = number("slot")?;
        let pool = self
            .pools
            .iter_mut()
            .find(|pool| pool.epoch == epoch)
            .ok_or("Image issue d’un pool GPU inconnu.")?;
        if !pool.ready
            || number("tab")? != self.key.tab
            || slot >= pool.frames.len() as u64
            || frame_id <= self.last_frame
            || fds.len() != 1
            || pool.frames[slot as usize].is_some()
        {
            return Err("Identité, fence ou crédit de surface GPU invalide.".into());
        }
        let surface = &pool.surfaces[slot as usize];
        let descriptor = surface.descriptor().clone();
        if number("width")? != u64::from(descriptor.width)
            || number("height")? != u64::from(descriptor.height)
        {
            return Err("Dimensions GPU différentes du pool négocié.".into());
        }
        // Export the GBM plane once per pool. Every frame borrows the same
        // owned descriptor through Arc, rather than repeating PRIME export.
        let plane = pool.planes[slot as usize].clone();
        let resource = Arc::new(SharedGpuImage::new(
            descriptor.clone(),
            plane,
            fds.pop().expect("checked fence"),
            SurfaceId {
                epoch,
                slot: slot as u8,
                frame_id,
            },
            self.release.clone(),
            input,
            Arc::downgrade(&pool.lifetime),
        ));
        pool.frames[slot as usize] = Some(frame_id);
        self.last_frame = frame_id;
        Ok(PageSurface::External(Arc::new(PageExternalFrame {
            width: descriptor.width,
            height: descriptor.height,
            revision,
            epoch,
            slot: slot as u8,
            frame_id,
            resource,
        })))
    }
    pub(crate) fn shutdown(&mut self) {
        for pool in &mut self.pools {
            let _ = self.outgoing.try_send(GpuCommand::Retire {
                tab: self.key.tab,
                epoch: pool.epoch,
            });
        }
    }
}
impl Drop for GpuSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}
