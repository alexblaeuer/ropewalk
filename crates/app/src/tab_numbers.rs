//! Numbers on tabs, right before the close button. A tab of libadwaita has no
//! place for them, so they are drawn above the tab bar.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

const GAP: f32 = 6.0;

/// A number and the start of its place, in the widget that draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct Number {
    text: String,
    x: f32,
    middle: f32,
    color: gdk::RGBA,
}

/// The widgets of a tab that matter here.
#[derive(Debug, Default)]
pub struct Parts {
    tab: glib::WeakRef<gtk::Widget>,
    title: glib::WeakRef<gtk::Widget>,
    close: glib::WeakRef<gtk::Widget>,
}

impl Parts {
    pub fn are_known(&self) -> bool {
        self.title.upgrade().is_some()
    }

    fn set(&self, tab: &gtk::Widget) {
        let title = descendant(tab, &|w| w.type_().name() == "AdwFadingLabel");
        let close = descendant(tab, &|w| w.has_css_class("tab-close-button"));
        // One is of no use without the other.
        if let (Some(title), Some(close)) = (title, close) {
            self.tab.set(Some(tab));
            self.title.set(Some(&title));
            self.close.set(Some(&close));
        }
    }
}

/// Where a number starts in its tab, and how wide the end of the tab with the
/// close button is. `close` is the start and the end of that button.
fn place(tab: f32, close: (f32, f32), number: f32) -> (f32, f32) {
    let (left, right) = close;
    if left + right > tab {
        (left - GAP - number, tab - left)
    } else {
        // In languages written from right to left.
        (right + GAP, right)
    }
}

/// The free space after the title. libadwaita itself keeps a long title away
/// from a close button that can be seen. If there is none, a title that would
/// reach the number needs the space of the button as well. Other titles do not,
/// so they stay where they are when the button appears.
fn margin(tab: f32, title: Title, number: f32, button: f32, button_shown: bool) -> f32 {
    let least = number + 2.0 * GAP;
    let most = least + button;
    // The title is centered, so it moves by half of what the margin changes.
    let start = title.start + (title.margin - least).max(0.0) / 2.0;
    if button_shown || start + title.text <= tab - most {
        least
    } else {
        most
    }
}

/// The title of a tab as it is now.
#[derive(Debug, Clone, Copy)]
struct Title {
    /// The space before it.
    start: f32,
    /// How wide the whole text is.
    text: f32,
    /// The space after it.
    margin: f32,
}

impl Title {
    fn of(title: &gtk::Widget, tab: &gtk::Widget) -> Option<Self> {
        let bounds = title.compute_bounds(tab)?;
        let start = if title.direction() == gtk::TextDirection::Rtl {
            tab.width() as f32 - bounds.x() - bounds.width()
        } else {
            bounds.x()
        };
        // This includes the margin.
        let (_, natural, ..) = title.measure(gtk::Orientation::Horizontal, -1);
        let margin = title.margin_end();
        Some(Self {
            start,
            text: (natural - margin) as f32,
            margin: margin as f32,
        })
    }
}

/// Finds the widgets of the tabs. libadwaita has no function for it.
pub fn find<'a>(bar: &adw::TabBar, parts: impl Fn(&adw::TabPage) -> Option<&'a Parts>) {
    let mut found = Vec::new();
    tab_widgets(bar.upcast_ref(), &mut found);
    for (page, tab) in found {
        if let Some(parts) = parts(&page) {
            parts.set(&tab);
        }
    }
}

fn tab_widgets(widget: &gtk::Widget, found: &mut Vec<(adw::TabPage, gtk::Widget)>) {
    let mut next = widget.first_child();
    while let Some(child) = next {
        if child.type_().name() == "AdwTab" {
            if child.has_property_with_type("page", adw::TabPage::static_type())
                && let Some(page) = child.property::<Option<adw::TabPage>>("page")
            {
                found.push((page, child.clone()));
            }
        } else {
            tab_widgets(&child, found);
        }
        next = child.next_sibling();
    }
}

fn descendant(widget: &gtk::Widget, wanted: &dyn Fn(&gtk::Widget) -> bool) -> Option<gtk::Widget> {
    let mut next = widget.first_child();
    while let Some(child) = next {
        if wanted(&child) {
            return Some(child);
        }
        if let Some(found) = descendant(&child, wanted) {
            return Some(found);
        }
        next = child.next_sibling();
    }
    None
}

mod imp {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    pub struct TabNumbers {
        pub numbers: RefCell<Vec<Number>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TabNumbers {
        const NAME: &'static str = "RopewalkTabNumbers";
        type Type = super::TabNumbers;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TabNumbers {}

    impl WidgetImpl for TabNumbers {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            for number in &*self.numbers.borrow() {
                let layout = self.obj().create_pango_layout(Some(&number.text));
                let height = layout.pixel_size().1 as f32;
                let y = (number.middle - height / 2.0).floor();
                snapshot.save();
                snapshot.translate(&graphene::Point::new(number.x, y));
                snapshot.append_layout(&layout, &number.color);
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct TabNumbers(ObjectSubclass<imp::TabNumbers>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl TabNumbers {
    pub fn new() -> Self {
        let numbers: Self = glib::Object::new();
        // The pointer is for the tabs below.
        numbers.set_can_target(false);
        numbers
    }

    pub fn show(&self, numbers: Vec<Number>) {
        if *self.imp().numbers.borrow() != numbers {
            self.imp().numbers.replace(numbers);
            self.queue_draw();
        }
    }

    /// Makes room in the tab, and says where the number goes. An empty text
    /// gives the room back.
    pub fn fit(&self, parts: &Parts, text: &str) -> Option<Number> {
        let title = parts.title.upgrade()?;
        if text.is_empty() {
            set_margin(&title, 0);
            return None;
        }
        let (tab, button) = (parts.tab.upgrade()?, parts.close.upgrade()?);
        let close = button.compute_bounds(&tab)?;
        let width = self.create_pango_layout(Some(text)).pixel_size().0 as f32;
        let close = (close.x(), close.x() + close.width());
        let whole = tab.width() as f32;
        let (x, end) = place(whole, close, width);
        let now = Title::of(&title, &tab)?;
        let margin = margin(whole, now, width, end, button.opacity() >= 1.0);
        set_margin(&title, margin.ceil() as i32);

        // In line with the title.
        let middle = graphene::Point::new(0.0, title.height() as f32 / 2.0);
        let middle = title.compute_point(self, &middle)?.y();
        let start = tab.compute_point(self, &graphene::Point::new(x, 0.0))?;
        // With many tabs, some are outside or only partly visible.
        let visible = tab
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|area| area.compute_bounds(self))
            .is_none_or(|area| {
                start.x() >= area.x() && start.x() + width <= area.x() + area.width()
            });
        (visible && tab.is_mapped()).then(|| Number {
            text: text.to_owned(),
            x: start.x(),
            middle,
            color: title.color(),
        })
    }
}

fn set_margin(title: &gtk::Widget, margin: i32) {
    if title.margin_end() != margin {
        title.set_margin_end(margin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stand_beside_the_close_button() {
        // The button takes 170 to 194 of 200, the number is 20 wide.
        assert_eq!(place(200.0, (170.0, 194.0), 20.0), (144.0, 30.0));
        // From right to left, everything is mirrored.
        assert_eq!(place(200.0, (6.0, 30.0), 20.0), (36.0, 30.0));
    }

    #[test]
    fn long_titles_stop_before_the_number() {
        let margin_of = |start, text, margin_now, shown| {
            let title = Title {
                start,
                text,
                margin: margin_now,
            };
            margin(200.0, title, 20.0, 30.0, shown)
        };
        // A short title does not move when the button appears.
        assert_eq!(margin_of(64.0, 40.0, 32.0, false), 32.0);
        assert_eq!(margin_of(64.0, 40.0, 32.0, true), 32.0);
        // A long one would reach the number, and then stays as it is.
        assert_eq!(margin_of(14.0, 140.0, 32.0, false), 62.0);
        assert_eq!(margin_of(0.0, 140.0, 62.0, false), 62.0);
        assert_eq!(margin_of(0.0, 140.0, 62.0, true), 32.0);
        // A title that is short again moves back.
        assert_eq!(margin_of(49.0, 40.0, 62.0, false), 32.0);
    }
}
