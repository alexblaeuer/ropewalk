//! The tree on the left and the sessions on the right, with a divider between.
//!
//! `gtk::Paned` has no largest size, and it forgets the wish of the user when
//! the window gets small. So this wrapper places the divider itself.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::split::explain_divider;

const SMALLEST: i32 = 230;
const LARGEST: i32 = 560;
const USUAL: i32 = 262;
const SESSIONS_SMALLEST: i32 = 420;
/// Width of the visible divider, also set in the style sheet.
pub const LINE: i32 = 1;
/// How far beside the divider a click still counts.
const REACH: f64 = 6.0;

pub const SMALLEST_WINDOW: i32 = SMALLEST + LINE + SESSIONS_SMALLEST;

mod imp {
    use super::*;

    type Callback = Box<dyn Fn(u32)>;

    #[derive(Default)]
    pub struct SideSplit {
        pub paned: gtk::Paned,
        /// What the user wants. A small window may give less.
        pub wanted: Cell<i32>,
        /// We move the divider ourselves, not the user.
        pub placing: Cell<bool>,
        /// Time of the last press on the divider.
        pub pressed: Cell<Option<u32>>,
        pub callback: RefCell<Option<Callback>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SideSplit {
        const NAME: &'static str = "RopewalkSideSplit";
        type Type = super::SideSplit;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for SideSplit {
        fn constructed(&self) {
            self.parent_constructed();
            self.paned.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.paned.unparent();
        }
    }

    impl WidgetImpl for SideSplit {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let m = self.paned.measure(orientation, for_size);
            (m.0, m.1, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.placing.set(true);
            let position = fitting(self.wanted.get(), width);
            if self.paned.position() != position {
                self.paned.set_position(position);
            }
            self.paned.allocate(width, height, baseline, None);
            self.placing.set(false);
        }
    }
}

glib::wrapper! {
    pub struct SideSplit(ObjectSubclass<imp::SideSplit>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn fitting(wanted: i32, window: i32) -> i32 {
    let largest = LARGEST.min(window - LINE - SESSIONS_SMALLEST);
    wanted.min(largest).max(SMALLEST)
}

impl SideSplit {
    /// `resized` gets each new width that the user chooses.
    pub fn new(
        side: &impl IsA<gtk::Widget>,
        sessions: &impl IsA<gtk::Widget>,
        resized: impl Fn(u32) + 'static,
    ) -> Self {
        let split: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        let imp = split.imp();
        imp.wanted.set(USUAL);
        imp.callback.replace(Some(Box::new(resized)));
        side.set_width_request(SMALLEST);
        sessions.set_width_request(SESSIONS_SMALLEST);
        let paned = &imp.paned;
        paned.add_css_class("side");
        paned.set_focusable(true);
        paned.set_resize_start_child(false);
        paned.set_shrink_start_child(false);
        paned.set_shrink_end_child(false);
        paned.set_start_child(Some(side));
        paned.set_end_child(Some(sessions));
        paned.update_property(&[gtk::accessible::Property::Label(
            "Divider between connections and sessions",
        )]);
        explain_divider(
            paned,
            LINE,
            REACH,
            "Drag to change the width. Double-click for the usual width.",
        );

        let weak = split.downgrade();
        paned.connect_position_notify(move |paned| {
            if let Some(split) = weak.upgrade()
                && !split.imp().placing.get()
            {
                split.choose(paned.position());
            }
        });
        split.follow_double_click();
        split
    }

    /// Restores a width from an earlier run.
    pub fn set_side_width(&self, width: u32) {
        let width = i32::try_from(width).unwrap_or(LARGEST);
        self.imp().wanted.set(width.clamp(SMALLEST, LARGEST));
        self.queue_allocate();
    }

    fn choose(&self, width: i32) {
        let imp = self.imp();
        let width = fitting(width, self.width());
        imp.wanted.set(width);
        imp.placing.set(true);
        imp.paned.set_position(width);
        imp.placing.set(false);
        if let Some(callback) = &*imp.callback.borrow() {
            callback(width.unsigned_abs());
        }
    }

    fn follow_double_click(&self) {
        let press = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = self.downgrade();
        press.connect_pressed(move |gesture, _, x, _| {
            let Some(split) = weak.upgrade() else { return };
            let imp = split.imp();
            if (x - f64::from(imp.paned.position())).abs() > REACH {
                imp.pressed.set(None);
                return;
            }
            // Counted here, because the gesture of gtk::Paned takes over and
            // resets the counter of this one.
            let time = gesture.current_event_time();
            let limit = split.settings().gtk_double_click_time().unsigned_abs();
            let last = imp.pressed.replace(Some(time));
            if last.is_some_and(|last| time.wrapping_sub(last) <= limit) {
                split.choose(USUAL);
            }
        });
        self.add_controller(press);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_stays_within_limits() {
        assert_eq!(fitting(300, 1000), 300);
        assert_eq!(fitting(100, 1000), 230);
        assert_eq!(fitting(900, 2000), 560);
        assert_eq!(fitting(560, 800), 379);
        assert_eq!(fitting(560, SMALLEST_WINDOW), 230);
    }
}
