# Genez native presentation patch

Upstream: eframe 0.31.1, crates.io release (MIT OR Apache-2.0), unmodified
license retained. The local patch changes `Cargo.toml`, `src/epi.rs` and
`src/native/glow_integration.rs` and adds `src/native/presentation.rs` and
`src/native/retained.rs`.

The additive `NativeOptions::glow_frame_callback` reports draw boundaries on
the owning thread with the native context current. Callbacks must never block.
The root viewport reports its physical output mode, index and output count.
The active monitor is sampled once per draw. The full list is refreshed when
moving between monitors or once per second. No output name or EDID is stored.
All viewports report paint boundaries. The root reports resource destruction.

EGL is preferred, preserving glutin's fallback, and every successful window
submission calls winit's `pre_present_notify` before buffer swap. `AfterSwap`
means the submission returned. On Wayland, the window frame callback paces
the opted-in application, avoiding a second wait in EGL.

On Linux with Wayland, the root surface can also provide `wp_presentation`
feedback. A private event queue on the existing display requests feedback
before swap and dispatches pending events without a round trip. The window
outlives the borrowed handles. At most eight callbacks are outstanding.
`Queued` associates a serial with the submission. `Feedback` carries the
compositor timestamp, refresh period or a discard. Unsupported backends keep reporting only
the existing draw and swap events.

The application never registers imported GL names as egui-owned textures.
Native resource ownership and fences remain in the isolated `genez-gpu` crate.


With `NativeOptions::glow_reuse_frame` the root can keep its last Wayland
commit when the application agrees. Exactly one immutable callback must have
the same Arc identity and clipping. Managed meshes, clear color, scale and
framebuffer dimensions must be unchanged. Texture changes, additional
viewports and platform actions force a paint. The cached primitives have
a 2 MiB allocation budget and hold at most one existing external frame.
A retained iteration still processes input, feedback and window actions.
It emits `Retained` and never reports a swap or a new presentation.
