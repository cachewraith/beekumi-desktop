//! Colour icons drawn at the exact number of device pixels they take on screen (#295). GPUI's
//! `img()` draws an SVG at twice its CSS size and shrinks it, mixing edge colours with the
//! transparent black around them; here the window shows each drawing 1:1. In its own crate so
//! the drawing is tested without a window.

mod cache;
mod child;
mod draw;
mod own;
mod svg;

pub use cache::Cache;
pub use child::{child_main, CHILD_ARG};
pub use draw::{Art, Pose};
pub use own::{
    dir, import, list, load, remove, valid_id, ImportError, FILE_MAX, ID_PREFIX, SIDE_MAX, SVG_MAX,
};
