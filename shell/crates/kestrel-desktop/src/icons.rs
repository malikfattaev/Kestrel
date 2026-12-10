//! Icons for the files in the user's Desktop folder, on a grid that fills from the top-right
//! corner like macOS. Icons can be dragged to any cell and keep their place, saved in the
//! file's metadata. Dragging on the empty desktop selects the icons inside a rectangle;
//! Ctrl or Shift adds to the selection. Double-click opens; right-click shows a menu.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::rc::Rc;

use gtk::pango::{EllipsizeMode, WrapMode};
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, Entry, EventControllerFocus,
    EventControllerKey, EventSequenceState, Fixed, GestureClick, GestureDrag, Image, Justification,
    Label, Orientation, PopoverMenu, PositionType, PropagationPhase, gdk, gio, glib, graphene,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::grid::{CELL_HEIGHT, CELL_WIDTH, Grid, Slot};

const ICON_SIZE: i32 = 64;
/// Width of an icon's name, in characters.
const LABEL_WIDTH_CHARS: i32 = 12;
const NEW_FOLDER_NAME: &str = "untitled folder";
/// Where an icon sits on the grid, as "col,row".
const SLOT_ATTRIBUTE: &str = "metadata::kestrel-desktop-slot";
const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::icon,\
    standard::is-hidden,standard::type,standard::size,standard::content-type,time::modified,\
    metadata::kestrel-desktop-slot";
/// Pointer travel before pressing turns into dragging icons or a selection rectangle.
const DRAG_THRESHOLD: f64 = 4.0;
/// How long dropped or sorted icons take to glide into their cells.
const GLIDE_MS: f64 = 180.0;

/// Orders offered by the desktop's "Sort By" menu: (action target, menu label).
const SORT_ORDERS: [(&str, &str); 4] = [
    ("name", "Name"),
    ("kind", "Kind"),
    ("modified", "Date Modified"),
    ("size", "Size"),
];

/// One file in the Desktop folder.
struct DesktopFile {
    file: gio::File,
    uri: String,
    label: String,
    icon: Option<gio::Icon>,
    is_dir: bool,
    content_type: String,
    size: i64,
    modified: i64,
    saved_slot: Option<Slot>,
}

impl PartialEq for DesktopFile {
    fn eq(&self, other: &Self) -> bool {
        self.uri == other.uri && self.label == other.label
    }
}

/// A file shown on the desktop.
struct Item {
    file: DesktopFile,
    widget: GBox,
    slot: Cell<Option<Slot>>,
    /// Set while the icon glides into its cell.
    glide: RefCell<Option<gtk::TickCallbackId>>,
}

/// What dragging with the primary button does.
enum Pointer {
    /// Moves the selected icons, each from where it was when the drag started. A press on
    /// an icon that is not dragged selects just that icon.
    Icons {
        icons: Vec<(usize, (f64, f64))>,
        pressed: usize,
        moved: bool,
    },
    /// Selects the icons a rectangle from `start` touches, along with `kept`.
    Band {
        start: (f64, f64),
        kept: HashSet<String>,
        moved: bool,
    },
}

struct Desktop {
    dir: gio::File,
    /// Holds the icons and anchors the context menus.
    root: GBox,
    canvas: Fixed,
    items: RefCell<Vec<Item>>,
    /// None until the desktop knows its size.
    grid: Cell<Option<Grid>>,
    /// URIs of the selected files.
    selected: RefCell<HashSet<String>>,
    pointer: RefCell<Option<Pointer>>,
    /// The selection rectangle.
    band: GBox,
    desktop_menu: PopoverMenu,
    /// For one selected item, and for several.
    item_menu: PopoverMenu,
    items_menu: PopoverMenu,
    /// Keeps the folder monitor alive for as long as the desktop exists.
    monitor: RefCell<Option<gio::FileMonitor>>,
}

pub fn window(app: &Application) -> ApplicationWindow {
    let desktop = Desktop::new();

    let window = ApplicationWindow::builder()
        .application(app)
        .child(&desktop.root)
        .build();
    window.add_css_class("kestrel-desktop");
    window.insert_action_group("desktop", Some(&desktop.actions()));
    window.init_layer_shell();
    window.set_layer(Layer::Bottom);
    // Keyboard focus only while renaming.
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.connect_realize(glib::clone!(
        #[weak]
        desktop,
        move |window| desktop.follow_size(window)
    ));

    desktop.reload();
    desktop.watch();
    desktop.connect_gestures();
    window
}

impl Desktop {
    fn new() -> Rc<Self> {
        let canvas = Fixed::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);

        let band = GBox::new(Orientation::Horizontal, 0);
        band.add_css_class("rubberband");
        band.set_can_target(false);
        band.set_visible(false);
        canvas.put(&band, 0.0, 0.0);

        let root = GBox::new(Orientation::Vertical, 0);
        root.append(&canvas);

        Rc::new(Self {
            dir: desktop_dir(),
            desktop_menu: menu_popover(&desktop_menu_model(), &root),
            item_menu: menu_popover(&item_menu_model(true), &root),
            items_menu: menu_popover(&item_menu_model(false), &root),
            root,
            canvas,
            band,
            items: RefCell::new(Vec::new()),
            grid: Cell::new(None),
            selected: RefCell::default(),
            pointer: RefCell::new(None),
            monitor: RefCell::new(None),
        })
    }

    /// The window owns these actions, and through them the desktop state: it lives exactly as
    /// long as the window. Every other handler holds a weak reference.
    fn actions(self: &Rc<Self>) -> gio::SimpleActionGroup {
        let group = gio::SimpleActionGroup::new();
        let add = |name: &str, handler: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let desktop = Rc::clone(self);
            action.connect_activate(move |_, _| handler(&desktop));
            group.add_action(&action);
        };
        add("new-folder", Self::new_folder);
        add("open-desktop", |desktop| launch(&desktop.dir));
        add("open", |desktop| {
            for file in desktop.selected_files() {
                launch(&file);
            }
        });
        add("rename", |desktop| {
            if let [file] = desktop.selected_files().as_slice() {
                desktop.rename(file.clone());
            }
        });
        add("trash", |desktop| {
            for file in desktop.selected_files() {
                if let Err(err) = file.trash(gio::Cancellable::NONE) {
                    eprintln!(
                        "kestrel-desktop: cannot move {} to trash: {err}",
                        file.uri()
                    );
                }
            }
            desktop.reload();
        });

        let sort = gio::SimpleAction::new("sort-by", Some(glib::VariantTy::STRING));
        let desktop = Rc::clone(self);
        sort.connect_activate(move |_, order| {
            if let Some(order) = order.and_then(|order| order.str()) {
                desktop.sort_by(order);
            }
        });
        group.add_action(&sort);
        group
    }

    fn list(&self) -> Vec<DesktopFile> {
        let enumerator = match self.dir.enumerate_children(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        ) {
            Ok(enumerator) => enumerator,
            Err(err) => {
                eprintln!("kestrel-desktop: cannot read the Desktop folder: {err}");
                return Vec::new();
            }
        };
        let mut files: Vec<DesktopFile> = enumerator
            .filter_map(Result::ok)
            .filter(|info| !info.is_hidden())
            .map(|info| {
                let file = self.dir.child(info.name());
                DesktopFile {
                    uri: file.uri().into(),
                    file,
                    label: info.display_name().into(),
                    icon: info.icon(),
                    is_dir: info.file_type() == gio::FileType::Directory,
                    content_type: info.content_type().map(Into::into).unwrap_or_default(),
                    size: info.size(),
                    modified: info
                        .modification_date_time()
                        .map_or(0, |time| time.to_unix()),
                    saved_slot: info
                        .attribute_string(SLOT_ATTRIBUTE)
                        .and_then(|text| Slot::parse(&text)),
                }
            })
            .collect();
        // New icons take free cells in name order.
        files.sort_by_cached_key(|file| file.label.to_lowercase());
        files
    }

    /// Rebuilds the icons when the folder's contents changed.
    fn reload(&self) {
        let files = self.list();
        {
            let items = self.items.borrow();
            if items.len() == files.len() && items.iter().zip(&files).all(|(i, f)| i.file == *f) {
                return;
            }
        }
        // The icons being dragged are about to be replaced.
        self.pointer.replace(None);
        self.band.set_visible(false);
        for item in self.items.borrow().iter() {
            self.canvas.remove(&item.widget);
        }
        let mut selected = self.selected.take();
        let items: Vec<Item> = files
            .into_iter()
            .map(|file| {
                let widget = item_widget(&file);
                if selected.contains(&file.uri) {
                    widget.add_css_class("selected");
                }
                // Shown once placed on the grid.
                widget.set_visible(false);
                self.canvas.put(&widget, 0.0, 0.0);
                Item {
                    file,
                    widget,
                    slot: Cell::new(None),
                    glide: RefCell::default(),
                }
            })
            .collect();
        selected.retain(|uri| items.iter().any(|item| item.file.uri == *uri));
        self.selected.replace(selected);
        *self.items.borrow_mut() = items;
        self.place_all();
    }

    /// Puts every icon in its saved cell, and icons without one (or whose cell is taken or
    /// off a smaller screen) in the first free cells.
    fn place_all(&self) {
        let Some(grid) = self.grid.get() else {
            return;
        };
        let items = self.items.borrow();
        let mut taken = HashSet::new();
        let mut unplaced = Vec::new();
        for item in items.iter() {
            match item.file.saved_slot {
                Some(slot) if grid.contains(slot) && taken.insert(slot) => {
                    self.put(item, slot, grid, false);
                }
                _ => unplaced.push(item),
            }
        }
        let mut free = grid.slots().filter(|slot| !taken.contains(slot));
        for item in unplaced {
            // A full screen stacks the rest on the last cell.
            let Some(slot) = free.next().or_else(|| grid.slots().last()) else {
                continue;
            };
            self.put(item, slot, grid, false);
            // Keep the place of icons that never had one, so later files do not move them.
            // An icon off a smaller screen keeps its saved cell for when it fits again.
            if item.file.saved_slot.is_none() {
                save_slot(&item.file.file, slot);
            }
        }
    }

    /// Puts an icon in a cell; with `glide`, it moves there smoothly from where it is.
    fn put(&self, item: &Item, slot: Slot, grid: Grid, glide: bool) {
        item.slot.set(Some(slot));
        if let Some(running) = item.glide.take() {
            running.remove();
        }
        let to = grid.origin(slot);
        item.widget.set_visible(true);
        if !glide {
            self.canvas.move_(&item.widget, to.0, to.1);
            return;
        }
        let from = self.canvas.child_position(&item.widget);
        let started = Cell::new(None);
        let running = item.widget.add_tick_callback(move |widget, clock| {
            let now = clock.frame_time() as f64 / 1000.0;
            let start = started.get().unwrap_or(now);
            started.set(Some(start));
            let t = ((now - start) / GLIDE_MS).min(1.0);
            // Ease out: fast at first, settling gently into the cell.
            let eased = 1.0 - (1.0 - t).powi(3);
            if let Some(canvas) = widget.parent().and_downcast::<Fixed>() {
                canvas.move_(
                    widget,
                    from.0 + (to.0 - from.0) * eased,
                    from.1 + (to.1 - from.1) * eased,
                );
            }
            if t < 1.0 {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        item.glide.replace(Some(running));
    }

    /// Lays the icons out again whenever the desktop surface changes size.
    fn follow_size(self: &Rc<Self>, window: &ApplicationWindow) {
        let Some(surface) = window.surface() else {
            return;
        };
        let resize = glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |surface: &gdk::Surface| {
                let grid = Grid::new(surface.width(), surface.height());
                if desktop.grid.replace(grid) != grid {
                    desktop.place_all();
                }
            }
        );
        resize(&surface);
        surface.connect_width_notify(resize.clone());
        surface.connect_height_notify(resize);
    }

    /// Arranges all icons in the given order, filling the grid from the top-right corner.
    fn sort_by(&self, order: &str) {
        let Some(grid) = self.grid.get() else {
            return;
        };
        let mut files = self.list();
        match order {
            "name" => {}
            "kind" => files.sort_by_cached_key(|file| {
                (
                    !file.is_dir,
                    file.content_type.clone(),
                    file.label.to_lowercase(),
                )
            }),
            "modified" => files.sort_by_key(|file| Reverse(file.modified)),
            "size" => files.sort_by_key(|file| (file.is_dir, Reverse(file.size))),
            _ => return,
        }
        let items = self.items.borrow();
        for (file, slot) in files.iter().zip(grid.slots()) {
            if let Some(item) = items.iter().find(|item| item.file.uri == file.uri) {
                self.put(item, slot, grid, true);
                save_slot(&item.file.file, slot);
            }
        }
    }

    fn watch(self: &Rc<Self>) {
        let monitor = match self
            .dir
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => monitor,
            Err(err) => {
                eprintln!("kestrel-desktop: cannot watch the Desktop folder: {err}");
                return;
            }
        };
        monitor.connect_changed(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |_, _, _, _| desktop.reload()
        ));
        self.monitor.replace(Some(monitor));
    }

    /// Clicks and drags are handled on the whole desktop. Capture phase: they are seen before
    /// a name field being edited takes them.
    fn connect_gestures(self: &Rc<Self>) {
        let secondary = GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .propagation_phase(PropagationPhase::Capture)
            .build();
        secondary.connect_pressed(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |gesture, _, x, y| {
                if desktop.menu_open() {
                    return;
                }
                gesture.set_state(EventSequenceState::Claimed);
                // Right-clicking a selected icon keeps the selection, as on macOS.
                let hit = desktop.item_at(x, y);
                if !hit.is_some_and(|index| desktop.is_selected(index)) {
                    desktop.select_only(hit);
                }
                let menu = match (hit, desktop.selected.borrow().len()) {
                    (None, _) => &desktop.desktop_menu,
                    (Some(_), 1) => &desktop.item_menu,
                    (Some(_), _) => &desktop.items_menu,
                };
                show_at(menu, x, y);
            }
        ));
        self.root.add_controller(secondary);

        let primary = GestureClick::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(PropagationPhase::Capture)
            .build();
        primary.connect_pressed(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |_, presses, x, y| {
                if presses == 2
                    && !desktop.menu_open()
                    && !desktop.is_editing_at(x, y)
                    && desktop.item_at(x, y).is_some()
                {
                    for file in desktop.selected_files() {
                        launch(&file);
                    }
                }
            }
        ));
        self.root.add_controller(primary);

        let drag = GestureDrag::builder()
            .button(gdk::BUTTON_PRIMARY)
            .propagation_phase(PropagationPhase::Capture)
            .build();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |gesture, x, y| desktop.press(x, y, gesture.current_event_state())
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |_, dx, dy| desktop.drag_update(dx, dy)
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |_, dx, dy| desktop.drag_end(dx, dy)
        ));
        // Another window can take the pointer mid-drag: nothing is left half done.
        drag.connect_cancel(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |_, _| desktop.drag_cancel()
        ));
        self.root.add_controller(drag);
    }

    /// A primary press: selects, and gets ready to move the selected icons or to draw a
    /// selection rectangle.
    fn press(&self, x: f64, y: f64, modifiers: gdk::ModifierType) {
        self.pointer.replace(None);
        if self.menu_open() || self.is_editing_at(x, y) {
            return;
        }
        // Pressing away from a name being edited finishes the edit, which may rename and
        // reload the icons; look up what was pressed afterwards.
        if let Some(window) = self.root.root() {
            window.set_focus(None::<&gtk::Widget>);
        }
        let adding =
            modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK);
        let pointer = match self.item_at(x, y) {
            Some(index) if adding => {
                self.toggle(index);
                None
            }
            Some(index) => {
                if !self.is_selected(index) {
                    self.select_only(Some(index));
                }
                let selected = self.selected.borrow();
                let icons = self
                    .items
                    .borrow()
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| selected.contains(&item.file.uri))
                    .map(|(i, item)| {
                        // Caught mid-glide, an icon moves on from where it is.
                        if let Some(running) = item.glide.take() {
                            running.remove();
                        }
                        (i, self.canvas.child_position(&item.widget))
                    })
                    .collect();
                Some(Pointer::Icons {
                    icons,
                    pressed: index,
                    moved: false,
                })
            }
            None => {
                let kept = if adding {
                    self.selected.borrow().clone()
                } else {
                    self.select_only(None);
                    HashSet::new()
                };
                Some(Pointer::Band {
                    start: (x, y),
                    kept,
                    moved: false,
                })
            }
        };
        self.pointer.replace(pointer);
    }

    fn drag_update(&self, dx: f64, dy: f64) {
        let mut pointer = self.pointer.borrow_mut();
        let items = self.items.borrow();
        match pointer.as_mut() {
            Some(Pointer::Icons { icons, moved, .. }) => {
                if !*moved {
                    if dx.hypot(dy) < DRAG_THRESHOLD {
                        return;
                    }
                    *moved = true;
                    // Above the other icons while they move.
                    for (index, _) in icons.iter() {
                        items[*index]
                            .widget
                            .insert_before(&self.canvas, None::<&gtk::Widget>);
                    }
                }
                for (index, (x, y)) in icons.iter() {
                    self.canvas.move_(&items[*index].widget, x + dx, y + dy);
                }
            }
            Some(Pointer::Band { start, kept, moved }) => {
                if !*moved {
                    if dx.hypot(dy) < DRAG_THRESHOLD {
                        return;
                    }
                    *moved = true;
                    self.band.insert_before(&self.canvas, None::<&gtk::Widget>);
                    self.band.set_visible(true);
                }
                let rect = graphene::Rect::new(
                    (start.0 + dx.min(0.0)) as f32,
                    (start.1 + dy.min(0.0)) as f32,
                    dx.abs() as f32,
                    dy.abs() as f32,
                );
                self.canvas
                    .move_(&self.band, f64::from(rect.x()), f64::from(rect.y()));
                self.band.set_size_request(dx.abs() as i32, dy.abs() as i32);
                let mut selection = kept.clone();
                for item in items.iter() {
                    if self.touches(item, &rect) {
                        selection.insert(item.file.uri.clone());
                    }
                }
                drop(items);
                self.set_selection(selection);
            }
            None => {}
        }
    }

    fn drag_end(&self, dx: f64, dy: f64) {
        match self.pointer.take() {
            Some(Pointer::Icons {
                icons, moved: true, ..
            }) => self.drop_icons(&icons, dx, dy),
            // A click on one of several selected icons selects just that one.
            Some(Pointer::Icons { pressed, .. }) => self.select_only(Some(pressed)),
            Some(Pointer::Band { .. }) => self.band.set_visible(false),
            None => {}
        }
    }

    /// Puts moved icons back where they were and takes the selection rectangle away.
    fn drag_cancel(&self) {
        match self.pointer.take() {
            Some(Pointer::Icons {
                icons, moved: true, ..
            }) => self.drop_icons(&icons, 0.0, 0.0),
            Some(Pointer::Band { .. }) => self.band.set_visible(false),
            _ => {}
        }
    }

    /// Drops each moved icon into the cell under its center, or the nearest free one, and
    /// lets it glide there.
    fn drop_icons(&self, icons: &[(usize, (f64, f64))], dx: f64, dy: f64) {
        let Some(grid) = self.grid.get() else {
            return;
        };
        let items = self.items.borrow();
        let moving: HashSet<usize> = icons.iter().map(|(index, _)| *index).collect();
        let mut taken: HashSet<Slot> = items
            .iter()
            .enumerate()
            .filter(|(index, _)| !moving.contains(index))
            .filter_map(|(_, item)| item.slot.get())
            .collect();
        for (index, (x, y)) in icons {
            let item = &items[*index];
            let target = grid.slot_at(
                x + dx + f64::from(CELL_WIDTH) / 2.0,
                y + dy + f64::from(CELL_HEIGHT) / 2.0,
            );
            let slot = if taken.contains(&target) {
                grid.nearest_free(target, &taken)
            } else {
                Some(target)
            };
            let Some(slot) = slot.or(item.slot.get()) else {
                continue;
            };
            taken.insert(slot);
            self.put(item, slot, grid, true);
            save_slot(&item.file.file, slot);
        }
    }

    /// Where an icon takes clicks and selection: its image and its name.
    fn hit_areas(&self, item: &Item) -> Vec<graphene::Rect> {
        if !item.widget.is_visible() {
            return Vec::new();
        }
        std::iter::successors(item.widget.first_child(), |child| child.next_sibling())
            .filter(|child| child.is_visible())
            .filter_map(|child| child.compute_bounds(&self.root))
            .collect()
    }

    /// The icon under a point given in the desktop's coordinates.
    fn item_at(&self, x: f64, y: f64) -> Option<usize> {
        let point = graphene::Point::new(x as f32, y as f32);
        self.items.borrow().iter().rposition(|item| {
            self.hit_areas(item)
                .iter()
                .any(|area| area.contains_point(&point))
        })
    }

    fn touches(&self, item: &Item, rect: &graphene::Rect) -> bool {
        self.hit_areas(item)
            .iter()
            .any(|area| area.intersection(rect).is_some())
    }

    /// Clicks in an open context menu also pass through the desktop, the menu's parent;
    /// they belong to the menu.
    fn menu_open(&self) -> bool {
        self.desktop_menu.is_visible()
            || self.item_menu.is_visible()
            || self.items_menu.is_visible()
    }

    /// Whether the point is on an icon whose name is being edited.
    fn is_editing_at(&self, x: f64, y: f64) -> bool {
        self.item_at(x, y)
            .is_some_and(|index| self.items.borrow()[index].widget.focus_child().is_some())
    }

    fn set_selection(&self, selection: HashSet<String>) {
        for item in self.items.borrow().iter() {
            if selection.contains(&item.file.uri) {
                item.widget.add_css_class("selected");
            } else {
                item.widget.remove_css_class("selected");
            }
        }
        self.selected.replace(selection);
    }

    fn select_only(&self, index: Option<usize>) {
        let uri = index.and_then(|index| Some(self.items.borrow().get(index)?.file.uri.clone()));
        self.set_selection(uri.into_iter().collect());
    }

    fn toggle(&self, index: usize) {
        let Some(uri) = self
            .items
            .borrow()
            .get(index)
            .map(|item| item.file.uri.clone())
        else {
            return;
        };
        let mut selection = self.selected.borrow().clone();
        if !selection.remove(&uri) {
            selection.insert(uri);
        }
        self.set_selection(selection);
    }

    fn is_selected(&self, index: usize) -> bool {
        self.items
            .borrow()
            .get(index)
            .is_some_and(|item| self.selected.borrow().contains(&item.file.uri))
    }

    fn selected_files(&self) -> Vec<gio::File> {
        let selected = self.selected.borrow();
        self.items
            .borrow()
            .iter()
            .filter(|item| selected.contains(&item.file.uri))
            .map(|item| item.file.file.clone())
            .collect()
    }

    fn index_of(&self, file: &gio::File) -> Option<usize> {
        self.items
            .borrow()
            .iter()
            .position(|item| item.file.file.equal(file))
    }

    /// Creates an "untitled folder" and starts renaming it, as macOS does.
    fn new_folder(self: &Rc<Self>) {
        let folder = match create_untitled_folder(&self.dir) {
            Ok(folder) => folder,
            Err(err) => {
                eprintln!("kestrel-desktop: cannot create a folder: {err}");
                return;
            }
        };
        self.reload();
        self.rename(folder);
    }

    /// Turns the item's name into a text field, as macOS does. Enter or clicking elsewhere
    /// renames; Escape cancels.
    ///
    /// Starts once the current event is handled: a context menu that is still closing would
    /// otherwise take keyboard focus back from the field.
    fn rename(self: &Rc<Self>, file: gio::File) {
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move || desktop.edit_name(file)
        ));
    }

    fn edit_name(self: &Rc<Self>, file: gio::File) {
        let Some(index) = self.index_of(&file) else {
            return;
        };
        let (content, is_dir) = {
            let items = self.items.borrow();
            (items[index].widget.clone(), items[index].file.is_dir)
        };
        let Some(label) = content.last_child().and_downcast::<Label>() else {
            return;
        };
        self.select_only(Some(index));

        // As wide as a name label, so the icon keeps its cell while editing.
        let entry = Entry::builder()
            .text(label.text())
            .width_chars(LABEL_WIDTH_CHARS / 2)
            .max_width_chars(LABEL_WIDTH_CHARS)
            .xalign(0.5)
            .build();
        entry.add_css_class("rename");
        label.set_visible(false);
        content.append(&entry);

        let editing = Rc::new(Cell::new(true));
        let commit = Rc::new(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            #[weak]
            entry,
            #[weak]
            label,
            #[strong]
            editing,
            move || {
                if !editing.get() {
                    return;
                }
                let name = entry.text().trim().to_owned();
                if name.is_empty() || name == label.text() {
                    editing.set(false);
                    stop_editing(&entry, &label);
                    return;
                }
                match file.set_display_name(&name, gio::Cancellable::NONE) {
                    Ok(renamed) => {
                        // Clicking away to finish the edit clears the selection.
                        let keep_selected = !desktop.selected.borrow().is_empty();
                        editing.set(false);
                        stop_editing(&entry, &label);
                        desktop.reload();
                        if keep_selected {
                            desktop.select_only(desktop.index_of(&renamed));
                        }
                    }
                    Err(err) => {
                        entry.add_css_class("error");
                        entry.set_tooltip_text(Some(err.message()));
                    }
                }
            }
        ));

        entry.connect_activate(glib::clone!(
            #[strong]
            commit,
            move |_| commit()
        ));

        let focus = EventControllerFocus::new();
        focus.connect_leave(move |_| commit());
        entry.add_controller(focus);

        let keys = EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            entry,
            #[weak]
            label,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                editing.set(false);
                stop_editing(&entry, &label);
                glib::Propagation::Stop
            }
        ));
        entry.add_controller(keys);

        entry.grab_focus();
        // Select the name without its extension, as macOS does.
        let text = entry.text();
        let stem = match text.rfind('.') {
            Some(dot) if !is_dir && dot > 0 => &text[..dot],
            _ => text.as_str(),
        };
        entry.select_region(0, stem.chars().count() as i32);
    }
}

fn stop_editing(entry: &Entry, label: &Label) {
    if let Some(content) = entry.parent().and_downcast::<GBox>() {
        content.remove(entry);
    }
    label.set_visible(true);
}

fn save_slot(file: &gio::File, slot: Slot) {
    if let Err(err) = file.set_attribute_string(
        SLOT_ATTRIBUTE,
        &slot.to_text(),
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    ) {
        eprintln!(
            "kestrel-desktop: cannot save the place of {}: {err}",
            file.uri()
        );
    }
}

fn desktop_dir() -> gio::File {
    let path = glib::user_special_dir(glib::UserDirectory::Desktop)
        .unwrap_or_else(|| glib::home_dir().join("Desktop"));
    if let Err(err) = std::fs::create_dir_all(&path) {
        eprintln!("kestrel-desktop: cannot create {}: {err}", path.display());
    }
    gio::File::for_path(path)
}

/// Creates "untitled folder", or "untitled folder 2", 3… when the name is taken.
fn create_untitled_folder(dir: &gio::File) -> Result<gio::File, glib::Error> {
    for n in 1.. {
        let name = match n {
            1 => NEW_FOLDER_NAME.to_owned(),
            _ => format!("{NEW_FOLDER_NAME} {n}"),
        };
        let folder = dir.child(&name);
        match folder.make_directory(gio::Cancellable::NONE) {
            Ok(()) => return Ok(folder),
            Err(err) if err.matches(gio::IOErrorEnum::Exists) => continue,
            Err(err) => return Err(err),
        }
    }
    unreachable!("the folder counter is unbounded")
}

fn launch(file: &gio::File) {
    let context = gdk::Display::default().map(|display| display.app_launch_context());
    if let Err(err) = gio::AppInfo::launch_default_for_uri(&file.uri(), context.as_ref()) {
        eprintln!("kestrel-desktop: cannot open {}: {err}", file.uri());
    }
}

fn item_widget(file: &DesktopFile) -> GBox {
    let icon = match &file.icon {
        Some(icon) => Image::from_gicon(icon),
        None => Image::from_icon_name("text-x-generic"),
    };
    icon.set_pixel_size(ICON_SIZE);
    // Centered at their natural size, so the selection hugs the icon and the name.
    icon.set_halign(Align::Center);

    let label = Label::builder()
        .label(&file.label)
        .halign(Align::Center)
        .wrap(true)
        .wrap_mode(WrapMode::WordChar)
        .lines(2)
        .ellipsize(EllipsizeMode::End)
        .justify(Justification::Center)
        .max_width_chars(LABEL_WIDTH_CHARS)
        .build();

    let content = GBox::new(Orientation::Vertical, 4);
    content.add_css_class("desktop-item");
    content.set_size_request(CELL_WIDTH, -1);
    content.append(&icon);
    content.append(&label);
    content
}

fn desktop_menu_model() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some("New Folder"), Some("desktop.new-folder"));

    let sort = gio::Menu::new();
    for (order, label) in SORT_ORDERS {
        sort.append(Some(label), Some(&format!("desktop.sort-by::{order}")));
    }
    let arrange = gio::Menu::new();
    arrange.append_submenu(Some("Sort By"), &sort);
    menu.append_section(None, &arrange);

    let section = gio::Menu::new();
    section.append(Some("Open Desktop in Files"), Some("desktop.open-desktop"));
    menu.append_section(None, &section);
    menu
}

/// The menu for the selected items; renaming is offered for a single item.
fn item_menu_model(single: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some("Open"), Some("desktop.open"));
    let section = gio::Menu::new();
    if single {
        section.append(Some("Rename…"), Some("desktop.rename"));
    }
    section.append(Some("Move to Trash"), Some("desktop.trash"));
    menu.append_section(None, &section);
    menu
}

fn menu_popover(model: &gio::Menu, parent: &GBox) -> PopoverMenu {
    let popover = PopoverMenu::from_model(Some(model));
    popover.set_parent(parent);
    popover.set_has_arrow(false);
    popover.set_position(PositionType::Bottom);
    popover.set_halign(gtk::Align::Start);
    popover
}

fn show_at(popover: &PopoverMenu, x: f64, y: f64) {
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.popup();
}
