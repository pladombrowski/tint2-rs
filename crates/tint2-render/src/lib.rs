//! X11-free cairo rendering primitives ported from tint2 17.0.2.
//!
//! Every entry point takes a [`cairo::Context`] and never creates X11
//! surfaces, pixmaps or windows; surface creation and binding lives in
//! `tint2-x11::visual`. [`background`] ports `draw_rect_on_sides` and
//! `draw_background` from `util/common.c` and `util/area.c`, [`gradient`]
//! ports the gradient control-point geometry and pattern construction,
//! [`surface`] holds the clear/copy operations used by the area renderer,
//! [`font`]/[`text`] port pangocairo measurement, drawing and text-area sizing,
//! [`font_options`] reproduces the Xft font options cairo-xlib gives the C
//! panels, [`icon`]/[`xpm`] port icon loading, scaling, XPM decoding and ASB
//! adjustment, [`theme`] ports Freedesktop icon theme lookup, and
//! [`xrender`] holds the pixel conversion/heuristic-mask helpers used by the
//! XRender tray capture.

pub mod background;
pub mod font;
pub mod font_options;
pub mod gradient;
pub mod icon;
mod imlib;
mod rsvg;
pub mod surface;
pub mod text;
pub mod theme;
pub mod xpm;
pub mod xrender;

pub use background::{
    AreaGeom, MouseState, draw_background, draw_background_with_effects, draw_rect,
    draw_rect_on_sides,
};
pub use font::FontSpec;
pub use font_options::{FontOptions, apply_global as apply_global_font_options};
pub use gradient::{GradientRef, compute_control_point_offset, draw_gradient, draw_gradient_ref};
pub use icon::{IconImage, ImlibAlpha, MAX_ICON_PIXELS, MAX_ICON_SIDE};
pub use surface::{clear_transparent, copy_background_from_panel};
pub use text::{
    Orientation, TextAreaResize, TextGeometry, TextInsets, TextMetrics, TextSize,
    compute_available_size, compute_desired_size, compute_inner_size, compute_text_geometry,
    draw_layout, draw_text_area, draw_text_at, draw_text_line, resize_text_area, task_text_layout,
};
pub use theme::{DEFAULT_ICON, IconDir, IconDirType, IconTheme};
pub use xpm::{XpmImage, parse_xpm};
pub use xrender::{create_heuristic_mask, icon_from_get_image};
