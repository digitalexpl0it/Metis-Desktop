//! Single-child container that lays its child out rotated 90° clockwise, so
//! text reads top-to-bottom in vertical (left/right) edge bars without widening
//! the strip. The child keeps its own CSS; measurement swaps axes.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use std::cell::RefCell;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};

    #[derive(Default)]
    pub struct RotatedBin {
        pub(super) child: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RotatedBin {
        const NAME: &'static str = "MetisRotatedBin";
        type Type = super::RotatedBin;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("metis-rotated");
        }
    }

    impl ObjectImpl for RotatedBin {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for RotatedBin {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            if !child.should_layout() {
                return (0, 0, -1, -1);
            }
            let swapped = match orientation {
                gtk::Orientation::Horizontal => gtk::Orientation::Vertical,
                _ => gtk::Orientation::Horizontal,
            };
            let (min, nat, _, _) = child.measure(swapped, -1);
            (min, nat, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(child) = self.child.borrow().clone() else {
                return;
            };
            if !child.should_layout() {
                return;
            }
            // Rotate first, then shift right by our width so the child's
            // (height × width) box lands inside our (width × height) box.
            let transform = gsk::Transform::new()
                .translate(&graphene::Point::new(width as f32, 0.0))
                .rotate(90.0);
            child.allocate(height, width, -1, Some(transform));
        }
    }
}

glib::wrapper! {
    pub struct RotatedBin(ObjectSubclass<imp::RotatedBin>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl RotatedBin {
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let obj: Self = glib::Object::new();
        let child = child.as_ref().clone();
        child.set_parent(&obj);
        obj.imp().child.replace(Some(child));
        obj
    }
}
