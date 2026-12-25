//! nscripter-runtime — the session boundary: scene model, software
//! compositor, effects, text window, and the frame-pump session contract
//! matching the leaflegacy-present architecture.
//!
//! Crate layering: formats <- vm <- runtime. The runtime consumes the VM's
//! execution through the VisualSink seam; it never reaches into VM internals
//! beyond the public machine API the transcript harness also uses.

pub mod compositor;
pub mod effects;
pub mod imageloader;
pub mod scene;
pub mod session;
pub mod textwin;
pub mod visual_core;

pub use session::{AudioCommand, InputEvent, NsSession, PumpEvents, FRAME_MS};
