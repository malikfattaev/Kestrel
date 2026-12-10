//! Icons for the files in the user's Desktop folder, arranged like macOS: in columns from the
//! top-right corner. Double-click opens an item; right-click shows a context menu.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::pango::{EllipsizeMode, WrapMode};
use gtk::prelude::*;
use gtk::{
    Align, Application, ApplicationWindow, Box as GBox, Entry, EventControllerFocus,
    EventControllerKey, EventSequenceState, FlowBox, FlowBoxChild, GestureClick, Image,
    Justification, Label, Orientation, PopoverMenu, PositionType, PropagationPhase, SelectionMode,
    TextDirection, gdk, gio, glib, graphene,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

const ICON_SIZE: i32 = 64;
/// Width of an icon's name, in characters.
const LABEL_WIDTH_CHARS: i32 = 12;
const ATTRIBUTES: &str =
    "standard::name,standard::display-name,standard::icon,standard::is-hidden,standard::type";
const NEW_FOLDER_NAME: &str = "untitled folder";

/// One file shown on the desktop.
struct Item {
    file: gio::File,
    uri: String,
    label: String,
    icon: Option<gio::Icon>,
    is_dir: bool,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.uri == other.uri && self.label == other.label
    }
}

struct Desktop {
    dir: gio::File,
    /// Holds the grid and anchors the context menus. They cannot belong to the grid itself,
    /// which treats every child as an icon.
    root: GBox,
    grid: FlowBox,
    /// Items shown in the grid, in the same order as its children.
    items: RefCell<Vec<Item>>,
    desktop_menu: PopoverMenu,
    item_menu: PopoverMenu,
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

    desktop.reload();
    desktop.watch();
    desktop.connect_gestures();
    window
}

impl Desktop {
    fn new() -> Rc<Self> {
        let grid = FlowBox::builder()
            .orientation(Orientation::Vertical)
            .selection_mode(SelectionMode::Single)
            .activate_on_single_click(false)
            .homogeneous(true)
            .build();
        grid.add_css_class("desktop-grid");
        // Columns fill from the right edge, like macOS. Start is the right side in RTL, and
        // keeps the columns at their natural width instead of stretching across the screen.
        grid.set_direction(TextDirection::Rtl);
        grid.set_halign(Align::Start);

        let root = GBox::new(Orientation::Vertical, 0);
        grid.set_vexpand(true);
        root.append(&grid);

        let desktop = Rc::new(Self {
            dir: desktop_dir(),
            desktop_menu: menu_popover(&desktop_menu_model(), &root),
            item_menu: menu_popover(&item_menu_model(), &root),
            root,
            grid,
            items: RefCell::new(Vec::new()),
            monitor: RefCell::new(None),
        });

        desktop.grid.connect_child_activated(glib::clone!(
            #[weak]
            desktop,
            move |_, child| {
                if let Ok(index) = usize::try_from(child.index())
                    && let Some(item) = desktop.items.borrow().get(index)
                {
                    launch(&item.file);
                }
            }
        ));
        desktop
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
            if let Some(file) = desktop.selected_file() {
                launch(&file);
            }
        });
        add("rename", |desktop| {
            if let Some(file) = desktop.selected_file() {
                desktop.rename(file);
            }
        });
        add("trash", |desktop| {
            let Some(file) = desktop.selected_file() else {
                return;
            };
            match file.trash(gio::Cancellable::NONE) {
                Ok(()) => desktop.reload(),
                Err(err) => eprintln!("kestrel-desktop: cannot move to trash: {err}"),
            }
        });
        group
    }

    fn list(&self) -> Vec<Item> {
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
        let mut items: Vec<Item> = enumerator
            .filter_map(Result::ok)
            .filter(|info| !info.is_hidden())
            .map(|info| {
                let file = self.dir.child(info.name());
                Item {
                    uri: file.uri().into(),
                    file,
                    label: info.display_name().into(),
                    icon: info.icon(),
                    is_dir: info.file_type() == gio::FileType::Directory,
                }
            })
            .collect();
        items.sort_by_cached_key(|item| item.label.to_lowercase());
        items
    }

    /// Rebuilds the grid when the folder's contents changed.
    fn reload(&self) {
        let items = self.list();
        if *self.items.borrow() == items {
            return;
        }
        self.grid.remove_all();
        for item in &items {
            let widget = item_widget(item);
            self.grid.append(&widget);
            // Selection follows clicks only; a focusable icon would get selected on its own
            // as soon as the desktop takes keyboard focus.
            if let Some(child) = widget.parent() {
                child.set_focusable(false);
            }
        }
        *self.items.borrow_mut() = items;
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

    /// Clicks are handled on the whole desktop, not only on the icon columns. Capture phase:
    /// the grid's own click handling would otherwise claim presses on icons.
    fn connect_gestures(self: &Rc<Self>) {
        let secondary = GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .propagation_phase(PropagationPhase::Capture)
            .build();
        secondary.connect_pressed(glib::clone!(
            #[weak(rename_to = desktop)]
            self,
            move |gesture, _, x, y| {
                gesture.set_state(EventSequenceState::Claimed);
                let menu = match desktop.child_at(x, y) {
                    Some(child) => {
                        desktop.grid.select_child(&child);
                        &desktop.item_menu
                    }
                    None => {
                        desktop.grid.unselect_all();
                        &desktop.desktop_menu
                    }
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
            move |_, _, x, y| {
                let hit = desktop.child_at(x, y);
                if hit.is_none() {
                    desktop.grid.unselect_all();
                }
                // Clicking away from a name being edited finishes the edit.
                let inside_edit = hit.is_some_and(|child| child.focus_child().is_some());
                if !inside_edit && let Some(window) = desktop.root.root() {
                    window.set_focus(None::<&gtk::Widget>);
                }
            }
        ));
        self.root.add_controller(primary);
    }

    /// The icon under a point given in the desktop's coordinates.
    fn child_at(&self, x: f64, y: f64) -> Option<FlowBoxChild> {
        let point = self
            .root
            .compute_point(&self.grid, &graphene::Point::new(x as f32, y as f32))?;
        self.grid.child_at_pos(point.x() as i32, point.y() as i32)
    }

    fn selected_index(&self) -> Option<usize> {
        let child = self.grid.selected_children().into_iter().next()?;
        usize::try_from(child.index()).ok()
    }

    fn selected_file(&self) -> Option<gio::File> {
        let index = self.selected_index()?;
        self.items.borrow().get(index).map(|item| item.file.clone())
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

    fn index_of(&self, file: &gio::File) -> Option<usize> {
        self.items
            .borrow()
            .iter()
            .position(|item| item.file.equal(file))
    }

    fn select(&self, file: &gio::File) {
        let child = self
            .index_of(file)
            .and_then(|index| self.grid.child_at_index(index as i32));
        if let Some(child) = child {
            self.grid.select_child(&child);
        }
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
        let Some(child) = self.grid.child_at_index(index as i32) else {
            return;
        };
        let Some(content) = child.child().and_downcast::<GBox>() else {
            return;
        };
        let Some(label) = content.last_child().and_downcast::<Label>() else {
            return;
        };
        let is_dir = self.items.borrow()[index].is_dir;
        self.grid.select_child(&child);

        // As wide as a name label, so the icon column keeps its width while editing.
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
                        // Clicking away to finish the edit has already cleared the selection.
                        let keep_selected = !desktop.grid.selected_children().is_empty();
                        editing.set(false);
                        stop_editing(&entry, &label);
                        desktop.reload();
                        if keep_selected {
                            desktop.select(&renamed);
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

fn item_widget(item: &Item) -> GBox {
    let icon = match &item.icon {
        Some(icon) => Image::from_gicon(icon),
        None => Image::from_icon_name("text-x-generic"),
    };
    icon.set_pixel_size(ICON_SIZE);
    // Centered at their natural size, so the selection hugs the icon and the name.
    icon.set_halign(Align::Center);

    let label = Label::builder()
        .label(&item.label)
        .halign(Align::Center)
        .wrap(true)
        .wrap_mode(WrapMode::WordChar)
        .lines(2)
        .ellipsize(EllipsizeMode::End)
        .justify(Justification::Center)
        .max_width_chars(LABEL_WIDTH_CHARS)
        .build();

    let content = GBox::new(Orientation::Vertical, 4);
    // The grid is right-to-left for its layout only; names read left to right.
    content.set_direction(TextDirection::Ltr);
    content.add_css_class("desktop-item");
    content.append(&icon);
    content.append(&label);
    content
}

fn desktop_menu_model() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some("New Folder"), Some("desktop.new-folder"));
    let section = gio::Menu::new();
    section.append(Some("Open Desktop in Files"), Some("desktop.open-desktop"));
    menu.append_section(None, &section);
    menu
}

fn item_menu_model() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some("Open"), Some("desktop.open"));
    let section = gio::Menu::new();
    section.append(Some("Rename…"), Some("desktop.rename"));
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
    // The grid is right-to-left for its layout only; menus read left to right.
    popover.set_direction(TextDirection::Ltr);
    popover
}

fn show_at(popover: &PopoverMenu, x: f64, y: f64) {
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.popup();
}
