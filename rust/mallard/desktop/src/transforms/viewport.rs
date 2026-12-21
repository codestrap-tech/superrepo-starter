const MIN_SCALE: f32 = 0.15;
const MAX_SCALE: f32 = 2.5;
const PAD_X: f32 = 40.;
const PAD_TOP: f32 = 24.;
const PAD_BOTTOM: f32 = 64.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Viewport {
    pub scale: f32,
    pub x: f32,
    pub y: f32,
    pub auto: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Detail {
    Full,
    Names,
    Shapes,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            scale: 1.,
            x: 0.,
            y: 0.,
            auto: true,
        }
    }
}

impl Viewport {
    pub(crate) fn fit(content: (f32, f32), area: (f32, f32)) -> Self {
        let (width, height) = (content.0.max(1.), content.1.max(1.));
        let room_y = area.1 - PAD_TOP - PAD_BOTTOM;
        let scale = ((area.0 - 2. * PAD_X) / width)
            .min(room_y / height)
            .min(1.)
            .clamp(MIN_SCALE, MAX_SCALE);
        Self {
            scale,
            x: (area.0 - width * scale) / 2.,
            y: PAD_TOP + (room_y - height * scale) / 2.,
            auto: true,
        }
    }

    pub(crate) fn zoom(&mut self, factor: f32, about: (f32, f32)) {
        let scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        self.x = about.0 - (about.0 - self.x) * scale / self.scale;
        self.y = about.1 - (about.1 - self.y) * scale / self.scale;
        self.scale = scale;
        self.auto = false;
    }

    pub(crate) fn pan(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        self.auto = false;
    }

    pub(crate) fn center_on(&mut self, point: (f32, f32), area: (f32, f32)) {
        self.x = area.0 / 2. - point.0 * self.scale;
        self.y = (area.1 - 40.) / 2. - point.1 * self.scale;
        self.auto = false;
    }

    pub(crate) fn shows(&self, top_left: (f32, f32), size: (f32, f32), area: (f32, f32)) -> bool {
        let x = self.x + top_left.0 * self.scale;
        let y = self.y + top_left.1 * self.scale;
        x >= 8.
            && y >= 8.
            && x + size.0 * self.scale <= area.0 - 8.
            && y + size.1 * self.scale <= area.1 - 56.
    }

    pub(crate) fn detail(&self) -> Detail {
        if self.scale < 0.45 {
            Detail::Shapes
        } else if self.scale < 0.8 {
            Detail::Names
        } else {
            Detail::Full
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transforms::layout::layout;

    #[test]
    fn two_nodes_fit_at_full_size_and_centered() {
        let graph = layout(&[vec![], vec![0]]);
        let area = (1000., 700.);
        let view = Viewport::fit((graph.width, graph.height), area);
        assert_eq!(view.scale, 1.);
        assert!((view.x * 2. + graph.width - area.0).abs() < 0.01);
        assert_eq!(view.detail(), Detail::Full);
    }

    #[test]
    fn fifty_nodes_shrink_to_fit_inside_the_area() {
        let ups: Vec<Vec<usize>> = (0..50)
            .map(|n| if n < 10 { vec![] } else { vec![n - 10] })
            .collect();
        let graph = layout(&ups);
        let area = (900., 500.);
        let view = Viewport::fit((graph.width, graph.height), area);
        assert!(view.scale < 1.);
        assert!(view.x >= 0. && view.x + graph.width * view.scale <= area.0 + 0.01);
        assert!(view.y >= 0. && view.y + graph.height * view.scale <= area.1 + 0.01);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor() {
        let mut view = Viewport::fit((400., 200.), (800., 600.));
        let about = (310., 220.);
        let under = (
            (about.0 - view.x) / view.scale,
            (about.1 - view.y) / view.scale,
        );
        view.zoom(1.7, about);
        assert!((view.x + under.0 * view.scale - about.0).abs() < 0.01);
        assert!((view.y + under.1 * view.scale - about.1).abs() < 0.01);
        assert!(!view.auto);
    }
}
