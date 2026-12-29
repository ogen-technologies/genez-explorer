# Genez GPU boundary

This Linux crate loads EGL, GBM and GL dynamically. A missing library, extension,
render node or compatible modifier returns an error; callers keep CPU rendering.
It contains the native unsafe boundary while the application, infrastructure and
engine adapters retain `unsafe_code = "forbid"`.

The host captures its current EGL `Context`, obtains the actual DRM render node,
and allocates three `Surface`s through one `Allocator`. Only explicitly negotiated
single-plane ABGR8888/ARGB8888 buffers are admitted. GBM allocation is not assumed
to prove successful import: both endpoints must import each buffer and validate
its 2D texture and complete framebuffer before activating shared presentation.

Before advertising hardware sharing, the host calls
`Context::self_test_shared_surface()`. This allocates two real 16×16 GBM buffers,
imports their EGL images/FBOs, renders four colors through the presentation shader
and checks orientation and premultiplied alpha. Native acquire and release fences
must signal within the shared 500 ms probe budget; no `glFinish` is used. The
probe performs one diagnostic 1 KiB pixel readback and restores framebuffer,
viewport, shader, sampler, clear color and pixel-pack state. This startup-only
readback is never part of normal frame transport. A successful probe is cached;
`validated_format()` identifies the only modifier the host should advertise.
Failure leaves CPU presentation available. This probe establishes compatibility,
not a measured performance claim or a cross-process fence benchmark.

The worker retains `DisplayLease::from_render_node` through the patched Surfman
connection. That same connection remains available for WebGL. After Servo paints,
`prepare_for_rendering()` rebinds its source FBO and
`ImportedSurface::blit_from_current_framebuffer()` copies to the leased output
slot and exports the acquire fence. This performs no pixel readback or upload.

The UI polls `fence_ready` before sampling, then imports the fence with
`Context::wait_fence` to establish a GPU dependency. `draw` accepts physical
top-left coordinates, clips, optional rounded corners and a bounded 5×5 GPU glass
filter. It preserves premultiplied alpha and restores the embedder's GL state.
Keep a displayed slot leased across repeated draws. After its **last** sampling,
`Context::export_fence` creates the release fence; the producer must not overwrite
that slot until the release fence signals. Render credits and slot leases are
separate responsibilities of the process adapters.

`Context` and `ImportedSurface` are restricted to their creating thread/context.
Imported surfaces retain the context facade. Destruction while another context
is current is deferred; owners must make the original context current, drop its
imports and call `flush_deletions` before closing it. No destructor calls GL on a
foreign context. GBM buffers retain their allocator and keep their FD/BO alive.

`channel` sends a version 1 header and optional pixels with vectored
[sendmsg](https://man7.org/linux/man-pages/man2/sendmsg.2.html). After any positive
transfer only unsent bytes may be retried. Descriptor ownership is transferred
exactly once. The first recvmsg reads at most a fixed prefix and accepts older
writers that attached rights to a single byte. `recv_checked` enforces per-role
limits and validates metadata before reserving or consuming the pixel body.
A framing error terminates that stream. The desktop verifies each incoming
[sync file](https://docs.kernel.org/driver-api/sync_file.html) before it reaches
EGL. A valid descriptor still requires the ordinary readiness and GPU waits.

The `channel_bench` example measures a local round trip including JSON encoding,
parsing, descriptor transfer and consistency checks. It deliberately runs on one
thread with an inert descriptor to isolate transport from GPU scheduling. Run
`sh scripts/dev-local.sh run --offline --locked --profile browser -p genez-gpu --example channel_bench`
from the workspace root. Each run reports the median and p95 of 101 batch means
over 500 round trips per batch.

Run `cargo test -p genez-gpu --offline`. The software EGL probe compiles the real
page/filter shader and checks pixels, orientation, alpha and restored GL state;
it does **not** validate DMA-BUF, native fences or physical GPU performance. Set
`GENEZ_REQUIRE_GPU_PROBE=1` to make unavailable EGL a probe failure. SCM_RIGHTS
tests are explicitly ignored where execution restrictions reject FD transfer;
run them separately in the actual desktop environment.
