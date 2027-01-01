//! The Modern Renderer: draws the game's world from GPU-resident data (notes: `docs/re/native/renderer.md`).
//!
//! * [`scene`]: the neutral scene description ([`SceneData`] once per scene,
//!   [`FrameData`] per frame); no guest addresses, no Direct3D types.
//! * [`NativeRenderer`]: the Direct3D 11 side. [`NativeRenderer::upload`] puts a scene on
//!   the GPU (textures expanded to RGBA8 in texture arrays, static instances merged into
//!   camera-relative chunks, meshes for instancing, materials);
//!   [`NativeRenderer::begin_frame`] sends the frame's transforms (computed in f64,
//!   camera-relative), instances (phase, reflection scroll), static fades and per-frame
//!   geometry; [`NativeRenderer::draw_view`] draws one view (culling, batching; the view's
//!   sky and ground quads, then passes sky / opaque / decal / sorted blended) and flushes
//!   after view 0. Animated textures, the game's reflection coordinates and the fades'
//!   screen-door dither are computed in the shaders (`native.hlsl`), checked against CPU
//!   references on a GPU device (`gpu_tests`). Larger depth is nearer ([`DEPTH_SCALE`]).
//! * The backend's scene render target is the target (`crate::d3d`): the view is drawn before the game's picture,
//!   which then lands on top.

mod backing;
#[cfg(test)]
mod gpu_tests;
mod prepare;
mod renderer;
/// The scene description (crate `sr-scene`, shared with the runtime).
pub use sr_scene as scene;
#[cfg(test)]
pub(crate) mod test_scene;
mod timing;

pub use renderer::{DEPTH_SCALE, DrawStats, NativeRenderer, SceneStats, Target};
pub use scene::*;
