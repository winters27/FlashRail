//! What the widgets' pictures are drawn with: filled shapes on a square of so many units, sharp
//! at any size and scale.

use gpui_kit::{
    canvas, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, Background, Bounds,
    Canvas, PathBuilder, Pixels, Point, Window,
};

/// A colour that deepens from `top` to `foot`.
pub(crate) fn shade(top: u32, foot: u32) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(rgb(top), 0.0),
        linear_color_stop(rgb(foot), 1.0),
    )
}

/// Where a picture is drawn: its box, and the length of one of its units.
pub(crate) struct Pen<'a> {
    bounds: Bounds<Pixels>,
    unit: Pixels,
    window: &'a mut Window,
}

impl Pen<'_> {
    pub(crate) fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        point(
            self.bounds.origin.x + self.unit * x,
            self.bounds.origin.y + self.unit * y,
        )
    }

    pub(crate) fn round(&self, radius: f32) -> Point<Pixels> {
        point(self.unit * radius, self.unit * radius)
    }

    pub(crate) fn across(&self, units: f32) -> Pixels {
        self.unit * units
    }

    pub(crate) fn fill(&mut self, path: PathBuilder, ink: Background) {
        if let Ok(path) = path.build() {
            self.window.paint_path(path, ink);
        }
    }

    pub(crate) fn disc(&mut self, (x, y): (f32, f32), radius: f32, ink: Background) {
        let mut path = PathBuilder::fill();
        path.move_to(self.at(x - radius, y));
        path.arc_to(self.round(radius), px(0.0), false, true, self.at(x + radius, y));
        path.arc_to(self.round(radius), px(0.0), false, true, self.at(x - radius, y));
        path.close();
        self.fill(path, ink);
    }

    /// Lines with round ends.
    pub(crate) fn lines(
        &mut self,
        width: f32,
        lines: &[((f32, f32), (f32, f32))],
        ink: Background,
    ) {
        for ((from_x, from_y), (to_x, to_y)) in lines {
            let mut path = PathBuilder::stroke(self.unit * width);
            path.move_to(self.at(*from_x, *from_y));
            path.line_to(self.at(*to_x, *to_y));
            self.fill(path, ink);
            self.disc((*from_x, *from_y), width / 2.0, ink);
            self.disc((*to_x, *to_y), width / 2.0, ink);
        }
    }
}

/// A picture `size` across, drawn on a square of `units` a side.
pub(crate) fn picture(size: f32, units: f32, draw: impl Fn(&mut Pen) + 'static) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / units;
            draw(&mut Pen {
                bounds,
                unit,
                window,
            });
        },
    )
    .size(px(size))
    .flex_none()
}
