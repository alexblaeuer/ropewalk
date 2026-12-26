//! The sessions on top and the command bar below. The bar gets the height the
//! user wants, as long as enough is left for the terminals.

use std::cell::Cell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// What the terminals keep, if the window is large enough.
const SESSIONS_SMALLEST: i32 = 160;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct BarSplit {
        pub children: Cell<Option<(gtk::Widget, gtk::Widget)>>,
        /// Height of the bar above its smallest one.
        pub extra: Cell<i32>,
    }

    impl BarSplit {
        pub fn with<T>(&self, run: impl FnOnce(&gtk::Widget, &gtk::Widget) -> T) -> Option<T> {
            let children = self.children.take()?;
            self.children.set(Some(children.clone()));
            Some(run(&children.0, &children.1))
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BarSplit {
        const NAME: &'static str = "RopewalkBarSplit";
        type Type = super::BarSplit;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for BarSplit {
        fn dispose(&self) {
            if let Some((sessions, bar)) = self.children.take() {
                sessions.unparent();
                bar.unparent();
            }
        }
    }

    impl WidgetImpl for BarSplit {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let size = self.with(|sessions, bar| {
                let a = sessions.measure(orientation, -1);
                let b = if bar.is_visible() {
                    bar.measure(orientation, -1)
                } else {
                    (0, 0, -1, -1)
                };
                if orientation == gtk::Orientation::Vertical {
                    (a.0 + b.0, a.1 + b.1)
                } else {
                    (a.0.max(b.0), a.1.max(b.1))
                }
            });
            let (smallest, natural) = size.unwrap_or_default();
            (smallest, natural, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            self.with(|sessions, bar| {
                let mut below = 0;
                if bar.is_visible() {
                    let least = sessions.measure(gtk::Orientation::Vertical, width).0;
                    let smallest = bar.measure(gtk::Orientation::Vertical, width).0;
                    below = bar_height(smallest, self.extra.get(), least, height);
                    let place = gtk::gsk::Transform::new()
                        .translate(&gtk::graphene::Point::new(0.0, (height - below) as f32));
                    bar.allocate(width, below, -1, Some(place));
                }
                sessions.allocate(width, height - below, -1, None);
            });
        }
    }
}

glib::wrapper! {
    pub struct BarSplit(ObjectSubclass<imp::BarSplit>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn bar_height(smallest: i32, extra: i32, sessions: i32, all: i32) -> i32 {
    let largest = all - sessions.max(SESSIONS_SMALLEST);
    (smallest + extra).min(largest).max(smallest)
}

impl BarSplit {
    pub fn new(sessions: &impl IsA<gtk::Widget>, bar: &impl IsA<gtk::Widget>) -> Self {
        let split: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        sessions.set_parent(&split);
        bar.set_parent(&split);
        let children = (sessions.clone().upcast(), bar.clone().upcast());
        split.imp().children.set(Some(children));
        split
    }

    /// Height of the bar above its smallest one.
    pub fn set_extra(&self, extra: i32) {
        self.imp().extra.set(extra.max(0));
        self.queue_allocate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_keep_their_place() {
        assert_eq!(bar_height(100, 60, 85, 700), 160);
        assert_eq!(bar_height(100, 900, 85, 700), 540);
        assert_eq!(bar_height(100, 900, 200, 700), 500);
        // Too small for both: the bar stays usable.
        assert_eq!(bar_height(100, 60, 85, 200), 100);
    }
}
