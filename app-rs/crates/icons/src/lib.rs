//! Colour icons drawn at the exact number of device pixels they take on screen (#295). GPUI's
//! `img()` draws an SVG at twice its CSS size and shrinks it, mixing edge colours with the
//! transparent black around them; here the window shows each drawing 1:1. In its own crate so
//! the drawing is tested without a window.

mod cache;
mod draw;

pub use cache::Cache;
pub use draw::{Art, Pose};
