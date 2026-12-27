//! Two halves with a divider that can be dragged.
//!
//! `gtk::Paned` alone does not remember the share of each half exactly, and
//! its smallest sizes would also stop the window from becoming small. So this
//! wrapper places the divider before each layout.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::layout::{self, Axis, Size};

/// Width of the visible divider, also set in the style sheet.
pub const DIVIDER: i32 = 5;
/// How far beside the divider a click still counts.
const REACH: f64 = 3.0;
const KEY_STEP: i32 = 20;

/// Shows a help text on the divider only, not on what is beside it.
pub fn explain_divider(paned: &gtk::Paned, thickness: i32, reach: f64, help: &'static str) {
    paned.set_has_tooltip(true);
    paned.connect_query_tooltip(move |paned, x, y, by_keyboard, tooltip| {
        let is_row = paned.orientation() == gtk::Orientation::Horizontal;
        let along = f64::from(if is_row { x } else { y });
        let start = f64::from(paned.position());
        let end = start + f64::from(thickness);
        tooltip.set_text(Some(help));
        if by_keyboard {
            paned.is_focus()
        } else {
            (start - reach..=end + reach).contains(&along)
        }
    });
}

/// What the user did with the divider.
pub enum Change {
    Share(f64),
    /// The divider needs the keyboard no longer.
    Done,
}

mod imp {
    use super::*;

    type Callback = Box<dyn Fn(Change)>;

    #[derive(Default)]
    pub struct SplitView {
        pub paned: gtk::Paned,
        pub share: Cell<f64>,
        /// Smallest sizes of both halves along the split.
        pub smallest: Cell<(i32, i32)>,
        /// We move the divider ourselves, not the user.
        pub placing: Cell<bool>,
        /// Time and place of the last press on the divider.
        pub pressed: Cell<Option<u32>>,
        pub dragged: Cell<bool>,
        pub callback: RefCell<Option<Callback>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SplitView {
        const NAME: &'static str = "RopewalkSplitView";
        type Type = super::SplitView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for SplitView {
        fn constructed(&self) {
            self.parent_constructed();
            self.paned.set_parent(&*self.obj());
        }

        fn dispose(&self) {
            self.paned.unparent();
        }
    }

    impl WidgetImpl for SplitView {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let m = self.paned.measure(orientation, for_size);
            (m.0, m.1, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.placing.set(true);
            let position = self.obj().position(width, height, self.share.get());
            if self.paned.position() != position {
                self.paned.set_position(position);
            }
            self.paned.allocate(width, height, baseline, None);
            self.placing.set(false);
        }
    }
}

glib::wrapper! {
    pub struct SplitView(ObjectSubclass<imp::SplitView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SplitView {
    pub fn new(
        axis: Axis,
        share: f64,
        (first, first_min): (&gtk::Widget, Size),
        (second, second_min): (&gtk::Widget, Size),
        changed: impl Fn(Change) + 'static,
    ) -> Self {
        let view: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .build();
        let imp = view.imp();
        imp.share.set(share);
        imp.smallest.set(match axis {
            Axis::Row => (first_min.width, second_min.width),
            Axis::Column => (first_min.height, second_min.height),
        });
        imp.callback.replace(Some(Box::new(changed)));

        let paned = &imp.paned;
        paned.set_orientation(match axis {
            Axis::Row => gtk::Orientation::Horizontal,
            Axis::Column => gtk::Orientation::Vertical,
        });
        paned.set_wide_handle(true);
        paned.set_focusable(true);
        // Keeps the position that we set, whatever the size.
        paned.set_resize_start_child(false);
        paned.set_resize_end_child(true);
        // The smallest sizes are ours, see `position`.
        paned.set_shrink_start_child(true);
        paned.set_shrink_end_child(true);
        paned.set_start_child(Some(first));
        paned.set_end_child(Some(second));
        paned.update_property(&[gtk::accessible::Property::Label("Divider between panes")]);
        explain_divider(
            paned,
            DIVIDER,
            REACH,
            "Drag to change the size. Double-click to make both halves equal.",
        );
        view.follow_drag();
        view.follow_clicks();
        view.follow_keys();
        view
    }

    /// Takes a half out, so that it can be used elsewhere.
    pub fn release(paned: &gtk::Paned, child: &gtk::Widget) {
        if paned.start_child().as_ref() == Some(child) {
            paned.set_start_child(gtk::Widget::NONE);
        } else {
            paned.set_end_child(gtk::Widget::NONE);
        }
    }

    fn is_row(&self) -> bool {
        self.imp().paned.orientation() == gtk::Orientation::Horizontal
    }

    fn space(&self, width: i32, height: i32) -> i32 {
        (if self.is_row() { width } else { height }) - DIVIDER
    }

    fn position(&self, width: i32, height: i32, share: f64) -> i32 {
        let (first, second) = self.imp().smallest.get();
        layout::first_half(self.space(width, height), share, first, second)
    }

    fn tell(&self, change: Change) {
        if let Some(callback) = &*self.imp().callback.borrow() {
            callback(change);
        }
    }

    /// Moves the divider to a wish of the user, within the limits.
    fn move_to(&self, share: f64) {
        let imp = self.imp();
        let space = self.space(self.width(), self.height());
        if space <= 0 {
            return;
        }
        let position = self.position(self.width(), self.height(), share);
        imp.placing.set(true);
        imp.paned.set_position(position);
        imp.placing.set(false);
        // Keep an exact half exact, but do not store a place out of reach.
        let reached = f64::from(position) / f64::from(space);
        let share = if (reached - share).abs() * f64::from(space) <= 0.5 {
            share
        } else {
            reached
        };
        imp.share.set(share);
        self.tell(Change::Share(share));
    }

    fn follow_drag(&self) {
        let weak = self.downgrade();
        self.imp().paned.connect_position_notify(move |paned| {
            let Some(view) = weak.upgrade() else { return };
            if view.imp().placing.get() {
                return;
            }
            view.imp().dragged.set(true);
            let space = view.space(view.width(), view.height());
            if space > 0 {
                view.move_to(f64::from(paned.position()) / f64::from(space));
            }
        });
    }

    /// A click gives the divider the keyboard, a double-click makes both
    /// halves equal. After a drag the terminal gets the keyboard back.
    fn follow_clicks(&self) {
        let press = gtk::GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = self.downgrade();
        press.connect_pressed(move |gesture, _, x, y| {
            let Some(view) = weak.upgrade() else { return };
            let imp = view.imp();
            let along = if view.is_row() { x } else { y };
            let start = f64::from(imp.paned.position());
            if along < start - REACH || along > start + f64::from(DIVIDER) + REACH {
                imp.pressed.set(None);
                return;
            }
            // Counted here, because the gesture of gtk::Paned takes over and
            // resets the counter of this one.
            let time = gesture.current_event_time();
            let limit = view.settings().gtk_double_click_time().unsigned_abs();
            let double = imp
                .pressed
                .get()
                .is_some_and(|last| time.wrapping_sub(last) <= limit && !imp.dragged.get());
            imp.dragged.set(false);
            imp.pressed.set(Some(time));
            imp.paned.grab_focus();
            if double {
                view.move_to(0.5);
            }
        });
        self.add_controller(press);

        let release = gtk::EventControllerLegacy::new();
        release.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.downgrade();
        release.connect_event(move |_, event| {
            if event.event_type() == gdk::EventType::ButtonRelease
                && let Some(view) = weak.upgrade()
                && view.imp().dragged.get()
                && view.imp().paned.is_focus()
            {
                view.tell(Change::Done);
            }
            glib::Propagation::Proceed
        });
        self.add_controller(release);
    }

    fn follow_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| {
            use gdk::Key;
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            // Only this divider, not one further inside.
            if !view.imp().paned.is_focus() {
                return glib::Propagation::Proceed;
            }
            let step = match (key, view.is_row()) {
                (Key::Left, true) | (Key::Up, false) => -KEY_STEP,
                (Key::Right, true) | (Key::Down, false) => KEY_STEP,
                (Key::Left | Key::Right | Key::Up | Key::Down, _) => {
                    return glib::Propagation::Stop;
                }
                (Key::Escape | Key::Return | Key::KP_Enter, _) => {
                    view.tell(Change::Done);
                    return glib::Propagation::Stop;
                }
                _ => return glib::Propagation::Proceed,
            };
            let space = view.space(view.width(), view.height());
            if space > 0 {
                let position = view.imp().paned.position() + step;
                view.move_to(f64::from(position) / f64::from(space));
            }
            glib::Propagation::Stop
        });
        self.add_controller(keys);
    }
}
