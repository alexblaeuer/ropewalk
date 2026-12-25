//! How the panes of one tab share its space: a tree of splits.
//!
//! This knows only numbers, no widgets. The window builds its panes from it.

pub type PaneId = u64;
pub type SplitId = u64;

/// Smallest size of a pane that dragging a divider can reach.
pub const MIN_PANE: Size = Size {
    width: 170,
    height: 85,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

/// Where the second half of a split lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Next to the first one.
    Row,
    /// Below the first one.
    Column,
}

/// A side of a pane, or the way to its neighbour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Row,
            Self::Top | Self::Bottom => Axis::Column,
        }
    }

    /// The side that is nearest to a point, relative to the pane's size.
    pub fn nearest(x: f64, y: f64, width: f64, height: f64) -> Self {
        let (x, y) = (x / width.max(1.0), y / height.max(1.0));
        let mut best = (x, Self::Left);
        for candidate in [
            (1.0 - x, Self::Right),
            (y, Self::Top),
            (1.0 - y, Self::Bottom),
        ] {
            if candidate.0 < best.0 {
                best = candidate;
            }
        }
        best.1
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Pane(PaneId),
    Split {
        id: SplitId,
        axis: Axis,
        /// Part of the space that the first half gets, from 0 to 1.
        share: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl Node {
    /// Smallest size at which every pane inside keeps [`MIN_PANE`].
    pub fn min_size(&self, divider: i32) -> Size {
        match self {
            Self::Pane(_) => MIN_PANE,
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let (a, b) = (first.min_size(divider), second.min_size(divider));
                match axis {
                    Axis::Row => Size {
                        width: a.width + divider + b.width,
                        height: a.height.max(b.height),
                    },
                    Axis::Column => Size {
                        width: a.width.max(b.width),
                        height: a.height + divider + b.height,
                    },
                }
            }
        }
    }

    fn collect(&self, area: Area, found: &mut Vec<(PaneId, Area)>) {
        match self {
            Self::Pane(id) => found.push((*id, area)),
            Self::Split {
                axis,
                share,
                first,
                second,
                ..
            } => {
                let (a, b) = area.divide(*axis, *share);
                first.collect(a, found);
                second.collect(b, found);
            }
        }
    }

    fn without(self, pane: PaneId) -> Option<Self> {
        match self {
            Self::Pane(id) => (id != pane).then_some(self),
            Self::Split {
                id,
                axis,
                share,
                first,
                second,
            } => match (first.without(pane), second.without(pane)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    id,
                    axis,
                    share,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                // The other half takes the space.
                (rest, None) | (None, rest) => rest,
            },
        }
    }

    /// Returns whether the pane was found.
    fn split(&mut self, at: PaneId, new: PaneId, side: Side, split: SplitId) -> bool {
        match self {
            Self::Pane(id) if *id == at => {
                let (first, second) = match side {
                    Side::Left | Side::Top => (new, at),
                    Side::Right | Side::Bottom => (at, new),
                };
                *self = Self::Split {
                    id: split,
                    axis: side.axis(),
                    share: 0.5,
                    first: Box::new(Self::Pane(first)),
                    second: Box::new(Self::Pane(second)),
                };
                true
            }
            Self::Pane(_) => false,
            Self::Split { first, second, .. } => {
                first.split(at, new, side, split) || second.split(at, new, side, split)
            }
        }
    }

    fn set_share(&mut self, split: SplitId, new: f64) {
        if let Self::Split {
            id,
            share,
            first,
            second,
            ..
        } = self
        {
            if *id == split {
                *share = new.clamp(0.0, 1.0);
            } else {
                first.set_share(split, new);
                second.set_share(split, new);
            }
        }
    }
}

/// Part of the tab, where the whole tab is 1 by 1.
#[derive(Debug, Clone, Copy)]
struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Area {
    const ALL: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 1.0,
    };

    fn divide(self, axis: Axis, share: f64) -> (Self, Self) {
        let (mut a, mut b) = (self, self);
        match axis {
            Axis::Row => {
                a.right = self.left + (self.right - self.left) * share;
                b.left = a.right;
            }
            Axis::Column => {
                a.bottom = self.top + (self.bottom - self.top) * share;
                b.top = a.bottom;
            }
        }
        (a, b)
    }

    /// Length of the border that `other` shares with this side.
    fn border(self, other: Self, side: Side) -> f64 {
        let touches = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let adjacent = match side {
            Side::Left => touches(self.left, other.right),
            Side::Right => touches(self.right, other.left),
            Side::Top => touches(self.top, other.bottom),
            Side::Bottom => touches(self.bottom, other.top),
        };
        if !adjacent {
            return 0.0;
        }
        match side.axis() {
            Axis::Row => self.bottom.min(other.bottom) - self.top.max(other.top),
            Axis::Column => self.right.min(other.right) - self.left.max(other.left),
        }
    }
}

/// The panes of one tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    root: Option<Node>,
    next_split: SplitId,
}

impl Layout {
    pub fn new(pane: PaneId) -> Self {
        Self {
            root: Some(Node::Pane(pane)),
            next_split: 0,
        }
    }

    /// `None` once the last pane was removed.
    pub fn root(&self) -> Option<&Node> {
        self.root.as_ref()
    }

    /// All panes, from the top left to the bottom right.
    pub fn panes(&self) -> Vec<PaneId> {
        self.areas().into_iter().map(|(id, _)| id).collect()
    }

    /// Puts a new pane at one side of an existing one. Each gets half of the
    /// space. Returns `false` if there is no pane `at`, or `new` is already here.
    pub fn split(&mut self, at: PaneId, new: PaneId, side: Side) -> bool {
        if self.panes().contains(&new) {
            return false;
        }
        let id = self.next_split;
        let done = self
            .root
            .as_mut()
            .is_some_and(|root| root.split(at, new, side, id));
        if done {
            self.next_split += 1;
        }
        done
    }

    pub fn remove(&mut self, pane: PaneId) {
        self.root = self.root.take().and_then(|root| root.without(pane));
    }

    /// Moves a pane to a side of another one in the same tab.
    pub fn move_to(&mut self, pane: PaneId, at: PaneId, side: Side) -> bool {
        let panes = self.panes();
        if pane == at || !panes.contains(&pane) || !panes.contains(&at) {
            return false;
        }
        self.remove(pane);
        self.split(at, pane, side)
    }

    pub fn set_share(&mut self, split: SplitId, share: f64) {
        if let Some(root) = &mut self.root {
            root.set_share(split, share);
        }
    }

    /// The pane next to this one. With several, the one with the longest
    /// common border.
    pub fn neighbour(&self, pane: PaneId, side: Side) -> Option<PaneId> {
        let areas = self.areas();
        let own = areas.iter().find(|(id, _)| *id == pane)?.1;
        let mut best = None;
        let mut longest = 1e-9;
        for (id, area) in areas {
            let border = own.border(area, side);
            if border > longest + 1e-9 {
                longest = border;
                best = Some(id);
            }
        }
        best
    }

    fn areas(&self) -> Vec<(PaneId, Area)> {
        let mut found = Vec::new();
        if let Some(root) = &self.root {
            root.collect(Area::ALL, &mut found);
        }
        found
    }
}

/// Size of the first half in pixels. `space` is without the divider. If the
/// smallest sizes do not fit, both halves share what there is.
pub fn first_half(space: i32, share: f64, min_first: i32, min_second: i32) -> i32 {
    let space = space.max(0);
    let needed = min_first + min_second;
    if needed > space {
        let part = f64::from(min_first) / f64::from(needed);
        return (f64::from(space) * part).round() as i32;
    }
    let wanted = (f64::from(space) * share).round() as i32;
    wanted.clamp(min_first, space - min_second)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 | 2
    /// --+--
    ///   3
    fn three() -> Layout {
        let mut layout = Layout::new(1);
        assert!(layout.split(1, 3, Side::Bottom));
        assert!(layout.split(1, 2, Side::Right));
        layout
    }

    #[test]
    fn splits_on_every_side() {
        for (side, order) in [
            (Side::Left, [2, 1]),
            (Side::Top, [2, 1]),
            (Side::Right, [1, 2]),
            (Side::Bottom, [1, 2]),
        ] {
            let mut layout = Layout::new(1);
            assert!(layout.split(1, 2, side));
            assert_eq!(layout.panes(), order, "{side:?}");
        }
        let mut layout = three();
        assert!(!layout.split(9, 4, Side::Left), "unknown pane");
        assert!(!layout.split(1, 3, Side::Left), "already there");
        assert_eq!(layout.panes(), [1, 2, 3]);
    }

    #[test]
    fn the_other_half_takes_the_space() {
        let mut layout = three();
        layout.remove(1);
        assert_eq!(layout.panes(), [2, 3]);
        assert_eq!(layout.neighbour(2, Side::Bottom), Some(3));
        layout.remove(9);
        layout.remove(3);
        assert_eq!(layout.root(), Some(&Node::Pane(2)));
        layout.remove(2);
        assert_eq!(layout.root(), None);
        assert!(layout.panes().is_empty());
    }

    #[test]
    fn deep_nesting() {
        let mut layout = Layout::new(0);
        for new in 1..40 {
            let side = if new % 2 == 0 {
                Side::Right
            } else {
                Side::Bottom
            };
            assert!(layout.split(new - 1, new, side));
        }
        assert_eq!(layout.panes(), (0..40).collect::<Vec<_>>());
        for gone in (0..39).step_by(2) {
            layout.remove(gone);
        }
        assert_eq!(layout.panes(), (1..40).step_by(2).collect::<Vec<_>>());
    }

    #[test]
    fn moves_inside_a_tab() {
        let mut layout = three();
        assert!(layout.move_to(3, 1, Side::Left));
        assert_eq!(layout.panes(), [3, 1, 2]);
        assert!(!layout.move_to(3, 3, Side::Left));
        assert!(!layout.move_to(3, 9, Side::Left));
        assert!(!layout.move_to(9, 3, Side::Left));
        assert_eq!(layout.panes(), [3, 1, 2]);
    }

    #[test]
    fn finds_neighbours() {
        let mut layout = three();
        assert_eq!(layout.neighbour(1, Side::Right), Some(2));
        assert_eq!(layout.neighbour(2, Side::Left), Some(1));
        assert_eq!(layout.neighbour(1, Side::Bottom), Some(3));
        assert_eq!(layout.neighbour(1, Side::Left), None);
        assert_eq!(layout.neighbour(1, Side::Top), None);
        assert_eq!(layout.neighbour(9, Side::Top), None);
        // The longer border decides.
        let Some(Node::Split { first, .. }) = layout.root() else {
            panic!("no split");
        };
        let Node::Split { id, .. } = **first else {
            panic!("no inner split");
        };
        layout.set_share(id, 0.2);
        assert_eq!(layout.neighbour(3, Side::Top), Some(2));
        layout.set_share(id, 0.8);
        assert_eq!(layout.neighbour(3, Side::Top), Some(1));
    }

    #[test]
    fn smallest_sizes_add_up() {
        let layout = three();
        let size = layout.root().unwrap().min_size(5);
        assert_eq!((size.width, size.height), (345, 175));
    }

    #[test]
    fn dividers_respect_the_smallest_size() {
        assert_eq!(first_half(1000, 0.3, 170, 170), 300);
        assert_eq!(first_half(1000, 0.0, 170, 345), 170);
        assert_eq!(first_half(1000, 1.0, 170, 345), 655);
        // Too small for both: they share.
        assert_eq!(first_half(200, 0.9, 170, 170), 100);
        assert_eq!(first_half(300, 0.9, 100, 200), 100);
        assert_eq!(first_half(-5, 0.5, 170, 170), 0);
    }

    #[test]
    fn the_nearest_side() {
        for (x, y, side) in [
            (10.0, 50.0, Side::Left),
            (390.0, 50.0, Side::Right),
            (200.0, 5.0, Side::Top),
            (200.0, 95.0, Side::Bottom),
        ] {
            assert_eq!(Side::nearest(x, y, 400.0, 100.0), side);
        }
    }
}
