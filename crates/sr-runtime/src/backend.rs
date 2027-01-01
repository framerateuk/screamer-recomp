//! What the runtime needs of a renderer: the game's picture from video memory (`vga`), and the Modern Renderer's 3D
//! layer under it (`profile::screamer::scene`).

use sr_scene::{FrameData, SceneData};

pub trait Backend: Send {
    /// The game's picture has this size from now on.
    fn open(&mut self, width: u32, height: u32) -> Result<(), String>;
    /// The picture, drawn over what the frame has so far: `picture`'s pixels where `mask` is true, as `parts`
    /// (rectangles of it, each anchored to the centre or one side of a widescreen view). First, under the picture:
    /// black over the whole view of strength `dim` (0 = none; a fade of the 3D layer), then `shades`.
    fn picture(&mut self, size: (u32, u32), pixels: &[u16], mask: &[bool], parts: &[Part], dim: u8, shades: &[Shade]);
    /// Show the frame.
    fn swap(&mut self);
    /// Wait until a frame can be shown without the present blocking (VSync on: the display
    /// has taken the previous one), at most `timeout`. False = not before the timeout.
    fn wait_ready(&mut self, _timeout: std::time::Duration) -> bool {
        true
    }
    /// Upload the scene of a race (once per race; replaces the previous one).
    fn scene(&mut self, scene: &SceneData) -> Result<(), String>;
    /// Draw a frame of the scene, under the picture that follows.
    fn view(&mut self, frame: &FrameData) -> Result<(), String>;
}

/// The rectangle `x0..x1` x `y0..y1` of the picture and where it goes in a widescreen view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub x0: u32,
    pub x1: u32,
    pub y0: u32,
    pub y1: u32,
    /// -1: moved to the left edge, 0: centred, 1: moved to the right edge.
    pub anchor: i32,
}

/// A box of translucent black between the 3D layer and the picture (the game darkens what is behind some of its HUD).
#[derive(Clone, Debug)]
pub struct Shade {
    /// Names the strengths (the renderer keeps the texture made of them).
    pub key: u64,
    /// The box in the picture's pixels, and the strength (0 to 255) at each.
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub alpha: Vec<u8>,
    /// As `Part::anchor`; 2: the picture's width stretched over the whole view.
    pub anchor: i32,
}
