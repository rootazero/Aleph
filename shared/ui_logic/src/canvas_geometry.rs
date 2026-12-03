use aleph_protocol::canvas::{parse_path_d, Shape};

/// Extent of all path coordinates, including control points.
pub fn path_extent(d: &str) -> Option<(f64, f64, f64, f64)> {
    let commands = parse_path_d(d).ok()?;
    let mut extent: Option<(f64, f64, f64, f64)> = None;
    for command in commands {
        for pair in command.coords().chunks_exact(2) {
            let (x, y) = (pair[0], pair[1]);
            extent = Some(match extent {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    extent
}

/// Axis-aligned bounds in Canvas coordinates. A path may extend past its box.
pub fn shape_bounds(shape: &Shape) -> [f64; 4] {
    let c = shape.common();
    let (mut x0, mut x1) = (c.x.min(c.x + c.w), c.x.max(c.x + c.w));
    let (mut y0, mut y1) = (c.y.min(c.y + c.h), c.y.max(c.y + c.h));
    if let Shape::Path { d, .. } = shape {
        if let Some((left, top, right, bottom)) = path_extent(d) {
            x0 = x0.min(c.x + left);
            y0 = y0.min(c.y + top);
            x1 = x1.max(c.x + right);
            y1 = y1.max(c.y + bottom);
        }
    }
    [x0, y0, x1 - x0, y1 - y0]
}

pub fn overlaps([x, y, w, h]: [f64; 4], [other_x, other_y, other_w, other_h]: [f64; 4]) -> bool {
    x <= other_x + other_w && other_x <= x + w && y <= other_y + other_h && other_y <= y + h
}

/// Raster size for a world-unit box, capped at 4096 pixels per side.
pub fn raster_dimensions(w: f64, h: f64) -> (u32, u32) {
    let scale = (4096.0 / w.max(h).max(1.0)).min(1.0);
    let px = |v: f64| (v.max(1.0) * scale).round().max(1.0) as u32;
    (px(w), px(h))
}
