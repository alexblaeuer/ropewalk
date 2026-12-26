//! Puts small widgets next to each other, in as many lines as they need.
//! `gtk::FlowBox` puts them into columns, and `adw::WrapBox` needs a newer
//! libadwaita than Ubuntu 24.04 has.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

const GAP: i32 = 4;

/// Where each widget goes in this width: x, y, width and height. Also returns
/// the height of all.
fn arrange(sizes: &[(i32, i32)], width: i32) -> (Vec<(i32, i32, i32, i32)>, i32) {
    let (mut x, mut y, mut line) = (0, 0, 0);
    let mut places = Vec::with_capacity(sizes.len());
    for (w, h) in sizes {
        let w = (*w).min(width);
        if x > 0 && x + w > width {
            x = 0;
            y += line + GAP;
            line = 0;
        }
        places.push((x, y, w, *h));
        x += w + GAP;
        line = line.max(*h);
    }
    (places, y + line)
}

fn children(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut next = widget.first_child();
    while let Some(child) = next {
        next = child.next_sibling();
        if child.should_layout() {
            found.push(child);
        }
    }
    found
}

/// The natural size of each, but no wider than there is room.
fn sizes(children: &[gtk::Widget], width: i32) -> Vec<(i32, i32)> {
    let size = |child: &gtk::Widget| {
        let (least, natural, ..) = child.measure(gtk::Orientation::Horizontal, -1);
        let w = natural.min(width).max(least);
        (w, child.measure(gtk::Orientation::Vertical, w).1)
    };
    children.iter().map(size).collect()
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct WrapLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for WrapLayout {
        const NAME: &'static str = "RopewalkWrapLayout";
        type Type = super::WrapLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for WrapLayout {}

    impl LayoutManagerImpl for WrapLayout {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let children = children(widget);
            if orientation == gtk::Orientation::Vertical {
                let width = if for_size < 0 { i32::MAX / 2 } else { for_size };
                let (_, height) = arrange(&sizes(&children, width), width);
                return (height, height, -1, -1);
            }
            let widths = children.iter().map(|child| child.measure(orientation, -1));
            let (mut least, mut natural) = (0, 0);
            for (min, nat, ..) in widths {
                least = least.max(min);
                natural += nat + GAP;
            }
            (least, least.max(natural - GAP), -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, _: i32, _: i32) {
            let children = children(widget);
            let (places, _) = arrange(&sizes(&children, width), width);
            for (child, (x, y, w, h)) in children.iter().zip(places) {
                child.size_allocate(&gtk::Allocation::new(x, y, w, h), -1);
            }
        }
    }
}

glib::wrapper! {
    pub struct WrapLayout(ObjectSubclass<imp::WrapLayout>) @extends gtk::LayoutManager;
}

/// An empty box with this layout.
pub fn wrap_box() -> gtk::Box {
    let wrapped = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    wrapped.set_layout_manager(Some(glib::Object::new::<WrapLayout>()));
    wrapped
}

#[cfg(test)]
mod tests {
    use super::arrange;

    #[test]
    fn starts_a_new_line_when_there_is_no_room() {
        let sizes = [(40, 10), (50, 20), (30, 10), (500, 10)];
        let (places, height) = arrange(&sizes, 100);
        let expected = [
            (0, 0, 40, 10),
            (44, 0, 50, 20),
            (0, 24, 30, 10),
            (0, 38, 100, 10),
        ];
        assert_eq!(places, expected);
        assert_eq!(height, 48);
        assert_eq!(arrange(&[], 100).1, 0);
    }
}
