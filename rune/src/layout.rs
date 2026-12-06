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

#[cfg(test)]
mod tests {
    use super::*;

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
