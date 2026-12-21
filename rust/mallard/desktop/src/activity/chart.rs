use gpui_kit::*;

fn scaled(values: &[u32], bounds: Bounds<Pixels>, inset: Pixels) -> Vec<Point<Pixels>> {
    let top = values.iter().copied().max().unwrap_or(0).max(1) as f32;
    let steps = values.len().saturating_sub(1).max(1) as f32;
    let height = bounds.size.height - inset * 2.;
    values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            point(
                bounds.origin.x + bounds.size.width * (i as f32 / steps),
                bounds.origin.y + inset + height * (1. - *v as f32 / top),
            )
        })
        .collect()
}

fn stroke(points: &[Point<Pixels>], width: f32, color: Hsla, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(width));
    for (i, p) in points.iter().enumerate() {
        if i == 0 {
            path.move_to(*p);
        } else {
            path.line_to(*p);
        }
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub(crate) fn sparkline(values: Vec<u32>, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if values.len() > 1 {
                stroke(&scaled(&values, bounds, px(1.)), 1.2, color, window);
            }
        },
    )
    .w(px(56.))
    .h(px(14.))
}

pub(super) fn area(values: Vec<u32>, line: Hsla, fill: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if values.len() < 2 {
                return;
            }
            let points = scaled(&values, bounds, px(2.));
            let mut shape = PathBuilder::fill();
            shape.move_to(bounds.bottom_left());
            for p in &points {
                shape.line_to(*p);
            }
            shape.line_to(bounds.bottom_right());
            shape.close();
            if let Ok(shape) = shape.build() {
                window.paint_path(shape, fill);
            }
            stroke(&points, 1.6, line, window);
        },
    )
    .w_full()
    .h(px(150.))
}

pub(super) fn bars(values: Vec<u32>, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let top = values.iter().copied().max().unwrap_or(0).max(1) as f32;
            let slot = bounds.size.width / values.len().max(1) as f32;
            let gap = (slot * 0.25).min(px(4.));
            for (i, v) in values.iter().enumerate() {
                let height = bounds.size.height * (*v as f32 / top);
                if height <= px(0.) {
                    continue;
                }
                window.paint_quad(fill(
                    Bounds::new(
                        point(
                            bounds.origin.x + slot * i as f32,
                            bounds.origin.y + bounds.size.height - height,
                        ),
                        size(slot - gap, height),
                    ),
                    color,
                ));
            }
        },
    )
    .w_full()
    .h(px(64.))
}

pub(super) fn meter(share: f32, color: Hsla, track: Hsla) -> impl IntoElement {
    div().h(px(6.)).w_full().rounded_full().bg(track).child(
        div()
            .h_full()
            .rounded_full()
            .bg(color)
            .w(relative(share.clamp(0.02, 1.))),
    )
}
