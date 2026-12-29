//! Places what is in the header of a pane: the texts from the left, the buttons
//! at the right end. If there is not enough room, the less important parts give
//! way, so that all buttons that are shown are completely visible.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

const GAP: i32 = 8;
/// Between the buttons when the room is scarce.
const SMALL_GAP: i32 = 2;

/// The least and the natural width. Both are 0 for a part that is not there.
type Range = (i32, i32);

#[derive(Clone, Copy, Debug, Default)]
struct Wanted {
    dot: i32,
    name: Range,
    label: Range,
    state: Range,
    reconnect: i32,
    /// The width of all other buttons together, and how many they are.
    others: (i32, i32),
}

/// The width of each part. What has the width 0 is left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Given {
    name: i32,
    label: i32,
    state: i32,
    reconnect: bool,
    button_gap: i32,
}

/// A part and the gap after it.
fn with_gap(width: i32) -> i32 {
    if width > 0 { width + GAP } else { 0 }
}

impl Wanted {
    fn buttons(&self, reconnect: bool, gap: i32) -> i32 {
        let (mut width, mut count) = self.others;
        if reconnect && self.reconnect > 0 {
            width += self.reconnect;
            count += 1;
        }
        width + gap * (count - 1).max(0)
    }

    fn least(&self) -> i32 {
        with_gap(self.dot) + with_gap(self.label.0) + self.buttons(false, SMALL_GAP)
    }

    fn natural(&self) -> i32 {
        [self.dot, self.name.1, self.label.1, self.state.1]
            .map(with_gap)
            .iter()
            .sum::<i32>()
            + self.buttons(true, GAP)
    }

    /// The state gives way first, then the name, then the button to reconnect,
    /// then the gaps between the buttons, and the label last.
    fn share(&self, width: i32) -> Given {
        for (reconnect, button_gap) in [(true, GAP), (false, GAP), (false, SMALL_GAP)] {
            let used =
                with_gap(self.dot) + with_gap(self.label.1) + self.buttons(reconnect, button_gap);
            let room = width - used;
            if room < with_gap(self.name.0) {
                continue;
            }
            let name = self.name.1.min(room - GAP).max(0);
            let state = self.state.1.min(room - with_gap(name) - GAP);
            return Given {
                name,
                label: self.label.1,
                state: if state < self.state.0 {
                    0
                } else {
                    state.max(0)
                },
                reconnect,
                button_gap,
            };
        }
        let room = width - with_gap(self.dot) - self.buttons(false, SMALL_GAP) - GAP;
        let beside_name = room - with_gap(self.name.0);
        let (name, label) = if beside_name >= self.label.0 {
            (self.name.0, beside_name)
        } else {
            (0, room)
        };
        Given {
            name,
            label: label.min(self.label.1).max(self.label.0),
            state: 0,
            reconnect: false,
            button_gap: SMALL_GAP,
        }
    }
}

/// What the header consists of, from left to right. The other buttons are the
/// children after the state.
pub struct Parts {
    pub dot: gtk::Widget,
    pub name: gtk::Widget,
    pub label: gtk::Widget,
    pub state: gtk::Widget,
    pub reconnect: gtk::Widget,
}

struct WeakParts {
    dot: glib::WeakRef<gtk::Widget>,
    name: glib::WeakRef<gtk::Widget>,
    label: glib::WeakRef<gtk::Widget>,
    state: glib::WeakRef<gtk::Widget>,
    reconnect: glib::WeakRef<gtk::Widget>,
}

impl WeakParts {
    fn upgrade(&self) -> Option<Parts> {
        Some(Parts {
            dot: self.dot.upgrade()?,
            name: self.name.upgrade()?,
            label: self.label.upgrade()?,
            state: self.state.upgrade()?,
            reconnect: self.reconnect.upgrade()?,
        })
    }
}

fn range(widget: &gtk::Widget) -> Range {
    if !widget.should_layout() {
        return (0, 0);
    }
    let (least, natural, ..) = widget.measure(gtk::Orientation::Horizontal, -1);
    (least, natural)
}

impl Parts {
    fn buttons(&self) -> Vec<gtk::Widget> {
        let mut found = Vec::new();
        let mut next = self.state.next_sibling();
        while let Some(button) = next {
            next = button.next_sibling();
            if button.should_layout() {
                found.push(button);
            }
        }
        found
    }

    fn wanted(&self) -> Wanted {
        let others = self.buttons().into_iter().filter(|b| *b != self.reconnect);
        Wanted {
            dot: range(&self.dot).1,
            name: range(&self.name),
            label: range(&self.label),
            state: range(&self.state),
            reconnect: range(&self.reconnect).1,
            others: others.fold((0, 0), |(width, count), button| {
                (width + range(&button).1, count + 1)
            }),
        }
    }
}

mod imp {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Default)]
    pub struct HeaderLayout {
        pub(super) parts: OnceCell<WeakParts>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HeaderLayout {
        const NAME: &'static str = "RopewalkHeaderLayout";
        type Type = super::HeaderLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for HeaderLayout {}

    impl HeaderLayout {
        fn parts(&self) -> Option<Parts> {
            self.parts.get()?.upgrade()
        }
    }

    impl LayoutManagerImpl for HeaderLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            _: i32,
        ) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                let Some(parts) = self.parts() else {
                    return (0, 0, -1, -1);
                };
                let wanted = parts.wanted();
                let least = wanted.least();
                return (least, least.max(wanted.natural()), -1, -1);
            }
            let (mut least, mut natural) = (0, 0);
            let mut next = widget.first_child();
            while let Some(child) = next {
                next = child.next_sibling();
                if child.should_layout() {
                    let (min, nat, ..) = child.measure(orientation, -1);
                    least = least.max(min);
                    natural = natural.max(nat);
                }
            }
            (least, natural, -1, -1)
        }

        fn allocate(&self, _: &gtk::Widget, width: i32, height: i32, _: i32) {
            let Some(parts) = self.parts() else { return };
            let wanted = parts.wanted();
            let given = wanted.share(width);
            let place = |widget: &gtk::Widget, x: i32, width: i32| {
                widget.set_child_visible(width > 0);
                if width > 0 {
                    widget.size_allocate(&gtk::Allocation::new(x, 0, width, height), -1);
                }
            };
            let mut x = 0;
            for (part, width) in [
                (&parts.dot, wanted.dot),
                (&parts.name, given.name),
                (&parts.label, given.label),
                (&parts.state, given.state),
            ] {
                if part.should_layout() {
                    place(part, x, width);
                    x += with_gap(width);
                }
            }
            let mut x = width - wanted.buttons(given.reconnect, given.button_gap);
            for button in parts.buttons() {
                if button == parts.reconnect && !given.reconnect {
                    place(&button, 0, 0);
                    continue;
                }
                let width = range(&button).1;
                place(&button, x, width);
                x += width + given.button_gap;
            }
        }
    }
}

glib::wrapper! {
    pub struct HeaderLayout(ObjectSubclass<imp::HeaderLayout>) @extends gtk::LayoutManager;
}

impl HeaderLayout {
    pub fn new(parts: &Parts) -> Self {
        let layout: Self = glib::Object::new();
        // It was created just now, so there is nothing in it yet.
        let _ = layout.imp().parts.set(WeakParts {
            dot: parts.dot.downgrade(),
            name: parts.name.downgrade(),
            label: parts.label.downgrade(),
            state: parts.state.downgrade(),
            reconnect: parts.reconnect.downgrade(),
        });
        layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Wanted = Wanted {
        dot: 7,
        name: (10, 80),
        label: (22, 200),
        state: (10, 40),
        reconnect: 24,
        others: (98, 4),
    };

    fn used(wanted: &Wanted, given: &Given) -> i32 {
        [wanted.dot, given.name, given.label, given.state]
            .map(with_gap)
            .iter()
            .sum::<i32>()
            + wanted.buttons(given.reconnect, given.button_gap)
    }

    #[test]
    fn shows_everything_when_there_is_room() {
        let given = ALL.share(ALL.natural());
        let expected = Given {
            name: 80,
            label: 200,
            state: 40,
            reconnect: true,
            button_gap: GAP,
        };
        assert_eq!(given, expected);
        assert_eq!(ALL.share(1000), expected);
    }

    #[test]
    fn never_uses_more_than_there_is() {
        let no_label = Wanted {
            label: (0, 0),
            ..ALL
        };
        let no_dot = Wanted { dot: 0, ..ALL };
        let quiet = Wanted {
            state: (0, 0),
            ..ALL
        };
        for wanted in [ALL, no_label, no_dot, quiet] {
            for width in wanted.least()..600 {
                let given = wanted.share(width);
                assert!(used(&wanted, &given) <= width, "{width}: {given:?}");
            }
        }
    }

    #[test]
    fn gives_way_in_order() {
        for width in ALL.least()..ALL.natural() {
            let given = ALL.share(width);
            assert!(given.state < 40, "{width}: {given:?}");
            if given.name < 80 {
                assert_eq!(given.state, 0, "{width}: {given:?}");
            }
            if given.label < 200 {
                assert!(!given.reconnect, "{width}: {given:?}");
                assert!(given.name <= 10, "{width}: {given:?}");
            }
        }
        assert_eq!(ALL.share(ALL.least()).label, 22);
    }
}
