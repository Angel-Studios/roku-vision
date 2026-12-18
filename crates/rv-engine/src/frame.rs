//! Frame types, active area detection, and color convert for a surface that draws video.

pub use rv_decode::{
    ActiveArea, AreaRule, DecodedFrame, Frame, Rect, RgbaImage, detect_active_area, encode_png,
    i420_to_rgba,
};
