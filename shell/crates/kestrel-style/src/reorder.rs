//! A row or grid of same-size items the user can reorder by dragging, as in the macOS
//! Dock: the dragged item follows the pointer and the others glide aside to make room.
//! A press that does not move stays a click.
//!
//! Items keep their size and the widget keeps its own while they move: only the place
//! each item is drawn at changes, so dragging never resizes the window around it.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{EventSequenceState, GestureDrag, PropagationPhase, glib, graphene, gsk};

/// How far the pointer moves before a press becomes a drag.
const DRAG_THRESHOLD: f64 = 6.0;
/// How long items take to glide into their places, in microseconds.
const GLIDE_US: i64 = 220_000;

/// Told the new order when the user drops an item somewhere new.
type Reordered = dyn Fn(&[usize]);

glib::wrapper! {
    pub struct Reorder(ObjectSubclass<imp::Reorder>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Reorder {
    /// Items `spacing` pixels apart, in rows of `columns`, or all in one row for None.
    pub fn new(columns: Option<usize>, spacing: i32) -> Self {
        let reorder: Self = glib::Object::new();
        reorder.imp().columns.set(columns);
        reorder.imp().spacing.set(spacing);
        reorder
    }

    /// Shows these items in this order; the first `movable` of them can be reordered.
    /// An item that was already shown glides from where it was to its new place.
    pub fn set_items(&self, widgets: &[gtk::Widget], movable: usize) {
        let imp = self.imp();
        imp.end_drag();
        let now = imp.now();
        let before = imp.positions(now.unwrap_or(i64::MAX));
        let old = imp.items.take();
        for item in &old {
            if !widgets.contains(&item.widget) {
                item.widget.unparent();
            }
        }
        let items = widgets.iter().enumerate().map(|(slot, widget)| {
            if widget.parent().as_ref() != Some(self.upcast_ref()) {
                widget.set_parent(self);
            }
            let from = old
                .iter()
                .position(|item| &item.widget == widget)
                .map(|index| before[index]);
            let glide = match (from, now) {
                (Some(from), Some(start)) if from != imp.slot_position(slot) => {
                    Some(Glide { from, start })
                }
                _ => None,
            };
            Item {
                widget: widget.clone(),
                glide,
            }
        });
        imp.items.replace(items.collect());
        imp.order.replace((0..widgets.len()).collect());
        imp.movable.set(movable.min(widgets.len()));
        imp.top.set(None);
        imp.animate();
        self.queue_resize();
    }

    /// The items in the order shown.
    pub fn widgets(&self) -> Vec<gtk::Widget> {
        let imp = self.imp();
        let items = imp.items.borrow();
        imp.order
            .borrow()
            .iter()
            .map(|&index| items[index].widget.clone())
            .collect()
    }

    /// Calls `f` with the new order, as indices into the items last given to `set_items`,
    /// whenever the user drops an item in a new place.
    pub fn connect_reordered(&self, f: impl Fn(&[usize]) + 'static) {
        self.imp().reordered.replace(Some(Box::new(f)));
    }
}

struct Item {
    widget: gtk::Widget,
    glide: Option<Glide>,
}

/// An item on its way from a point to its slot.
#[derive(Clone, Copy)]
struct Glide {
    from: (f64, f64),
    start: i64,
}

struct Drag {
    /// The dragged item, an index into `items`.
    item: usize,
    /// Where the press was, and where in the item.
    press: (f64, f64),
    grab: (f64, f64),
    /// Where the item is drawn while dragged.
    position: (f64, f64),
    active: bool,
    order_before: Vec<usize>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Reorder {
        /// Items per row; None puts every item in one row.
        pub columns: Cell<Option<usize>>,
        pub spacing: Cell<i32>,
        pub(super) items: RefCell<Vec<Item>>,
        /// The order shown: indices into `items`.
        pub order: RefCell<Vec<usize>>,
        /// Only the first `movable` items in the order can be dragged, and only among
        /// themselves.
        pub movable: Cell<usize>,
        /// The size of one item. It stays while there are no items, so a grid keeps its
        /// width.
        pub cell: Cell<(i32, i32)>,
        /// Where the items start inside the widget.
        pub origin: Cell<(f64, f64)>,
        pub(super) drag: RefCell<Option<Drag>>,
        /// The item drawn over the others: the one dragged last.
        pub top: Cell<Option<usize>>,
        pub reordered: RefCell<Option<Box<Reordered>>>,
        pub ticking: RefCell<Option<gtk::TickCallbackId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Reorder {
        const NAME: &'static str = "KestrelReorder";
        type Type = super::Reorder;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("reorder");
        }
    }

    impl ObjectImpl for Reorder {
        fn constructed(&self) {
            self.parent_constructed();
            let gesture = GestureDrag::builder()
                .button(gtk::gdk::BUTTON_PRIMARY)
                .propagation_phase(PropagationPhase::Capture)
                .build();
            let weak = self.obj().downgrade();
            gesture.connect_drag_begin(move |_, x, y| {
                if let Some(obj) = weak.upgrade() {
                    obj.imp().press(x, y);
                }
            });
            let weak = self.obj().downgrade();
            gesture.connect_drag_update(move |gesture, dx, dy| {
                if let Some(obj) = weak.upgrade() {
                    obj.imp().motion(gesture, dx, dy);
                }
            });
            let weak = self.obj().downgrade();
            gesture.connect_drag_end(move |_, _, _| {
                if let Some(obj) = weak.upgrade() {
                    obj.imp().release();
                }
            });
            let weak = self.obj().downgrade();
            gesture.connect_cancel(move |_, _| {
                if let Some(obj) = weak.upgrade() {
                    obj.imp().end_drag();
                }
            });
            self.obj().add_controller(gesture);
        }

        fn dispose(&self) {
            if let Some(ticking) = self.ticking.take() {
                ticking.remove();
            }
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Reorder {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            self.measure_cell();
            let (width, height) = self.content_size();
            let size = match orientation {
                gtk::Orientation::Horizontal => width,
                _ => height,
            };
            (size, size, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            self.measure_cell();
            let (content_width, content_height) = self.content_size();
            let origin = (
                f64::from((width - content_width).max(0) / 2),
                f64::from((height - content_height).max(0) / 2),
            );
            self.origin.set(origin);
            let (cell_width, cell_height) = self.cell.get();
            let scale = f64::from(self.obj().scale_factor());
            // On whole device pixels, so icons stay sharp while they move.
            let snap = |value: f64| ((value * scale).round() / scale) as f32;
            let positions = self.positions(self.now().unwrap_or(i64::MAX));
            for (item, (x, y)) in self.items.borrow().iter().zip(positions) {
                let point = graphene::Point::new(snap(origin.0 + x), snap(origin.1 + y));
                let transform = gsk::Transform::new().translate(&point);
                item.widget
                    .allocate(cell_width, cell_height, -1, Some(transform));
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let items = self.items.borrow();
            let top = self.top.get().filter(|&top| top < items.len());
            for (index, item) in items.iter().enumerate() {
                if Some(index) != top {
                    obj.snapshot_child(&item.widget, snapshot);
                }
            }
            if let Some(top) = top {
                obj.snapshot_child(&items[top].widget, snapshot);
            }
        }
    }

    impl Reorder {
        pub fn now(&self) -> Option<i64> {
            self.obj().frame_clock().map(|clock| clock.frame_time())
        }

        /// Takes the size of the largest item for every item.
        fn measure_cell(&self) {
            let items = self.items.borrow();
            if items.is_empty() {
                return;
            }
            let size = |orientation| {
                items
                    .iter()
                    .map(|item| item.widget.measure(orientation, -1).1)
                    .max()
                    .unwrap_or(0)
            };
            self.cell.set((
                size(gtk::Orientation::Horizontal),
                size(gtk::Orientation::Vertical),
            ));
        }

        /// A grid is as wide as all its columns; a row as long as its items.
        fn content_size(&self) -> (i32, i32) {
            let count = self.items.borrow().len();
            let columns = self.columns.get().unwrap_or(count);
            let rows = count.div_ceil(columns.max(1));
            let (width, height) = self.cell.get();
            let spacing = self.spacing.get();
            let span = |count: usize, size: i32| {
                if count == 0 {
                    0
                } else {
                    count as i32 * (size + spacing) - spacing
                }
            };
            (span(columns, width), span(rows, height))
        }

        /// The distance from one item to the next, across and down.
        fn step(&self) -> (f64, f64) {
            let (width, height) = self.cell.get();
            let spacing = self.spacing.get();
            (f64::from(width + spacing), f64::from(height + spacing))
        }

        fn per_row(&self) -> usize {
            self.columns.get().unwrap_or(usize::MAX).max(1)
        }

        pub fn slot_position(&self, slot: usize) -> (f64, f64) {
            let (x, y) = self.step();
            let per_row = self.per_row();
            ((slot % per_row) as f64 * x, (slot / per_row) as f64 * y)
        }

        /// The slot under a point, if any.
        fn slot_at(&self, x: f64, y: f64) -> Option<usize> {
            let (step_x, step_y) = self.step();
            if x < 0.0 || y < 0.0 || step_x <= 0.0 || step_y <= 0.0 {
                return None;
            }
            let (column, row) = ((x / step_x) as usize, (y / step_y) as usize);
            if column >= self.per_row() {
                return None;
            }
            let slot = row * self.per_row() + column;
            (slot < self.order.borrow().len()).then_some(slot)
        }

        /// Where each item is drawn at a time: the dragged one under the pointer, the
        /// others in their slots or on their way there.
        pub fn positions(&self, now: i64) -> Vec<(f64, f64)> {
            let items = self.items.borrow();
            let mut positions = vec![(0.0, 0.0); items.len()];
            for (slot, &index) in self.order.borrow().iter().enumerate() {
                let to = self.slot_position(slot);
                positions[index] = match items[index].glide {
                    Some(glide) => {
                        let t = ((now - glide.start) as f64 / GLIDE_US as f64).clamp(0.0, 1.0);
                        let ease = 1.0 - (1.0 - t).powi(3);
                        (
                            glide.from.0 + (to.0 - glide.from.0) * ease,
                            glide.from.1 + (to.1 - glide.from.1) * ease,
                        )
                    }
                    None => to,
                };
            }
            if let Some(drag) = self.drag.borrow().as_ref().filter(|drag| drag.active) {
                positions[drag.item] = drag.position;
            }
            positions
        }

        /// Shows the items in a new order, gliding each from where it is now.
        fn reorder(&self, order: Vec<usize>) {
            let Some(now) = self.now() else {
                self.order.replace(order);
                return;
            };
            let before = self.positions(now);
            self.order.replace(order);
            let order = self.order.borrow();
            let mut items = self.items.borrow_mut();
            for (slot, &index) in order.iter().enumerate() {
                if before[index] != self.slot_position(slot) {
                    items[index].glide = Some(Glide {
                        from: before[index],
                        start: now,
                    });
                }
            }
            drop((items, order));
            self.animate();
        }

        /// Redraws every frame while an item glides.
        pub fn animate(&self) {
            let gliding = self.items.borrow().iter().any(|item| item.glide.is_some());
            if !gliding || self.ticking.borrow().is_some() {
                self.obj().queue_allocate();
                return;
            }
            let id = self.obj().add_tick_callback(|obj, clock| {
                let imp = obj.imp();
                let now = clock.frame_time();
                obj.queue_allocate();
                let mut gliding = false;
                for item in imp.items.borrow_mut().iter_mut() {
                    if item
                        .glide
                        .is_some_and(|glide| now - glide.start >= GLIDE_US)
                    {
                        item.glide = None;
                    }
                    gliding |= item.glide.is_some();
                }
                if gliding {
                    glib::ControlFlow::Continue
                } else {
                    imp.ticking.take();
                    glib::ControlFlow::Break
                }
            });
            self.ticking.replace(Some(id));
        }

        fn press(&self, x: f64, y: f64) {
            let (origin_x, origin_y) = self.origin.get();
            let (x, y) = (x - origin_x, y - origin_y);
            let Some(slot) = self.slot_at(x, y).filter(|&slot| slot < self.movable.get()) else {
                return;
            };
            let at = self.slot_position(slot);
            self.drag.replace(Some(Drag {
                item: self.order.borrow()[slot],
                press: (x, y),
                grab: (x - at.0, y - at.1),
                position: at,
                active: false,
                order_before: self.order.borrow().clone(),
            }));
        }

        fn motion(&self, gesture: &GestureDrag, dx: f64, dy: f64) {
            let movable = self.movable.get();
            let mut guard = self.drag.borrow_mut();
            let Some(drag) = guard.as_mut() else {
                return;
            };
            if !drag.active {
                if movable < 2 || dx.hypot(dy) < DRAG_THRESHOLD {
                    return;
                }
                // From here on it is a drag, not a click on the item.
                drag.active = true;
                gesture.set_state(EventSequenceState::Claimed);
                self.items.borrow()[drag.item]
                    .widget
                    .add_css_class("dragging");
                self.top.set(Some(drag.item));
            }

            // Follows the pointer, kept over the movable items' slots.
            let (step_x, step_y) = self.step();
            let max_x = (movable.min(self.per_row()) - 1) as f64 * step_x;
            let max_y = self.slot_position(movable - 1).1;
            let x = (drag.press.0 + dx - drag.grab.0).clamp(0.0, max_x);
            let y = (drag.press.1 + dy - drag.grab.1).clamp(0.0, max_y);
            drag.position = (x, y);

            // The others make room where the item's middle is.
            let target = self
                .slot_at(x + step_x / 2.0, y + step_y / 2.0)
                .unwrap_or(movable - 1)
                .min(movable - 1);
            let item = drag.item;
            drop(guard);
            let mut order = self.order.borrow().clone();
            let current = order.iter().position(|&index| index == item);
            if current.is_some_and(|current| current != target) {
                order.retain(|&index| index != item);
                order.insert(target, item);
                self.reorder(order);
            } else {
                self.obj().queue_allocate();
            }
        }

        /// Drops the dragged item into its slot.
        fn release(&self) {
            let Some(drag) = self.finish_drag() else {
                return;
            };
            let order = self.order.borrow().clone();
            if order != drag.order_before
                && let Some(reordered) = self.reordered.borrow().as_ref()
            {
                reordered(&order);
            }
        }

        /// Ends a drag without a drop: the items go back where they were.
        pub fn end_drag(&self) {
            if let Some(drag) = self.finish_drag() {
                self.reorder(drag.order_before);
            }
        }

        /// Ends the drag, letting the dragged item glide from the pointer to its slot.
        fn finish_drag(&self) -> Option<Drag> {
            let drag = self.drag.take().filter(|drag| drag.active)?;
            let mut items = self.items.borrow_mut();
            let item = &mut items[drag.item];
            item.widget.remove_css_class("dragging");
            if let Some(start) = self.now() {
                item.glide = Some(Glide {
                    from: drag.position,
                    start,
                });
            }
            drop(items);
            self.animate();
            Some(drag)
        }
    }
}
