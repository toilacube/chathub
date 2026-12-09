//! Where the services sit in the content area: one pane, or two side by side with a divider
//! between them that drags the split ratio.

use crate::comp::Pane;
use crate::model::Model;

/// The divider's width between split panes, in points.
pub const DIVIDER: i32 = 6;

/// The panes for a content area of `w`×`h` points.
pub fn panes(model: &Model, w: i32, h: i32) -> Vec<Pane> {
    if w <= 0 || h <= 0 || model.len() == 0 {
        return Vec::new();
    }
    let pane = |row: usize, x: i32, w: i32| Pane {
        id: model.service(row).spec.id.to_string(),
        x,
        y: 0,
        w,
        h,
    };
    match model.split() {
        Some((left, right)) if w > DIVIDER * 2 => {
            let lw = left_width(w, model.split_ratio());
            vec![
                pane(left, 0, lw),
                pane(right, lw + DIVIDER, w - lw - DIVIDER),
            ]
        }
        _ => vec![pane(model.current(), 0, w)],
    }
}

/// The left pane's width for a split ratio.
pub fn left_width(w: i32, ratio: f64) -> i32 {
    ((f64::from(w - DIVIDER) * ratio).round() as i32).clamp(1, (w - DIVIDER - 1).max(1))
}

/// The split ratio that puts the left pane `left` points wide.
pub fn ratio_for(w: i32, left: f32) -> f64 {
    if w <= DIVIDER {
        0.5
    } else {
        f64::from(left) / f64::from(w - DIVIDER)
    }
}

/// The pane under a point, by service id.
pub fn pane_at(panes: &[Pane], x: f32, y: f32) -> Option<&str> {
    let (x, y) = (x as i32, y as i32);
    panes
        .iter()
        .find(|p| x >= p.x && x < p.x + p.w && y >= p.y && y < p.y + p.h)
        .map(|p| p.id.as_str())
}

/// Where a pane's windows live in the compositor's space. A desktop app zoomed by `zoom` gets a
/// window `zoom` times smaller than its pane (larger when zoomed out), which the scene draws
/// `zoom` times larger, so it fills the pane. The rects sit side by side in the space as the
/// panes do on screen, so a zoomed-out pane never overlaps its neighbour there.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub pane: Pane,
    pub zoom: f64,
    /// The rect in the compositor's space.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Place {
    /// A point on screen (content points) in the space.
    pub fn to_space(&self, x: f64, y: f64) -> (f64, f64) {
        (
            f64::from(self.x) + (x - f64::from(self.pane.x)) / self.zoom,
            f64::from(self.y) + (y - f64::from(self.pane.y)) / self.zoom,
        )
    }

    /// A point in the space on screen.
    pub fn to_screen(&self, x: f64, y: f64) -> (f64, f64) {
        (
            f64::from(self.pane.x) + (x - f64::from(self.x)) * self.zoom,
            f64::from(self.pane.y) + (y - f64::from(self.y)) * self.zoom,
        )
    }

    /// How far a screen point is from the pane (0 inside it).
    fn distance(&self, x: f64, y: f64) -> f64 {
        let p = &self.pane;
        let dx = (f64::from(p.x) - x).max(x - f64::from(p.x + p.w)).max(0.0);
        let dy = (f64::from(p.y) - y).max(y - f64::from(p.y + p.h)).max(0.0);
        dx.hypot(dy)
    }
}

/// The places of `panes`, with each pane's zoom (1 for none).
pub fn places(panes: &[Pane], zoom: impl Fn(&str) -> f64) -> Vec<Place> {
    let mut order: Vec<&Pane> = panes.iter().collect();
    order.sort_by_key(|p| (p.x, p.y));
    let mut shift = 0;
    let mut out = Vec::with_capacity(panes.len());
    for p in order {
        let z = zoom(&p.id);
        let z = if z.is_finite() && z > 0.0 { z } else { 1.0 };
        let w = ((f64::from(p.w) / z).round() as i32).max(1);
        let h = ((f64::from(p.h) / z).round() as i32).max(1);
        out.push(Place {
            pane: p.clone(),
            zoom: z,
            x: p.x + shift,
            y: p.y,
            w,
            h,
        });
        shift += w - p.w;
    }
    out
}

/// The place a screen point belongs to: the pane under it, else the nearest one.
pub fn place_at(places: &[Place], x: f64, y: f64) -> Option<&Place> {
    places
        .iter()
        .min_by(|a, b| a.distance(x, y).total_cmp(&b.distance(x, y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zoomed_pane_has_a_smaller_window_drawn_larger() {
        let pane = |id: &str, x, w| Pane {
            id: id.into(),
            x,
            y: 0,
            w,
            h: 600,
        };
        let panes = vec![pane("zalo", 0, 400), pane("slack", 406, 400)];
        // Not zoomed: the space is the screen.
        let p = places(&panes, |_| 1.0);
        assert_eq!((p[1].x, p[1].w, p[1].h), (406, 400, 600));
        assert_eq!(p[1].to_space(500.0, 300.0), (500.0, 300.0));
        // Zalo at 125%: a 320x480 window, drawn 1.25 times larger; Slack moves left in the space.
        let p = places(&panes, |id| if id == "zalo" { 1.25 } else { 1.0 });
        assert_eq!((p[0].x, p[0].w, p[0].h), (0, 320, 480));
        assert_eq!((p[1].x, p[1].w), (326, 400));
        assert_eq!(p[0].to_space(200.0, 300.0), (160.0, 240.0));
        assert_eq!(p[0].to_screen(160.0, 240.0), (200.0, 300.0));
        assert_eq!(p[1].to_space(406.0, 0.0), (326.0, 0.0));
        // Zalo at 50%: an 800x1200 window; Slack moves right, off Zalo's rect.
        let p = places(&panes, |id| if id == "zalo" { 0.5 } else { 1.0 });
        assert_eq!((p[0].w, p[0].h), (800, 1200));
        assert_eq!(p[1].x, 806);
        assert!(p[0].x + p[0].w <= p[1].x);
        // Points go to the pane under them, or the nearest (the divider, outside the content).
        assert_eq!(place_at(&p, 10.0, 10.0).unwrap().pane.id, "zalo");
        assert_eq!(place_at(&p, 405.0, 10.0).unwrap().pane.id, "slack");
        assert_eq!(place_at(&p, -5.0, 900.0).unwrap().pane.id, "zalo");
        assert!(place_at(&[], 0.0, 0.0).is_none());
    }

    fn model() -> Model {
        let mut m = Model::new(None);
        for row in 0..m.len() {
            m.set_enabled(row, true);
        }
        m
    }

    #[test]
    fn one_pane_fills_the_content() {
        let mut m = model();
        m.set_current(2);
        let p = panes(&m, 800, 600);
        assert_eq!(
            p,
            vec![Pane {
                id: m.service(2).spec.id.into(),
                x: 0,
                y: 0,
                w: 800,
                h: 600
            }]
        );
        assert!(panes(&m, 0, 600).is_empty());
    }

    #[test]
    fn a_split_has_two_panes_and_a_divider() {
        let mut m = model();
        m.set_current(0);
        m.open_split(1);
        let p = panes(&m, 806, 600);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].x, p[0].w), (0, 400));
        assert_eq!((p[1].x, p[1].w), (406, 400));
        assert_eq!(p[1].id, m.service(1).spec.id);
        m.set_split_ratio(0.25, false);
        let p = panes(&m, 806, 600);
        assert_eq!((p[0].w, p[1].x, p[1].w), (200, 206, 600));
        assert_eq!(pane_at(&p, 10.0, 10.0), Some(p[0].id.as_str()));
        assert_eq!(pane_at(&p, 203.0, 10.0), None);
        assert_eq!(pane_at(&p, 500.0, 599.0), Some(p[1].id.as_str()));
        assert!((ratio_for(806, 600.0) - 0.75).abs() < 1e-9);
    }
}
