//! A Nest window: the sidebar, a header with history buttons, the path bar and search,
//! the folder or the apps, and a status line. It turns what the user asks for into file
//! operations and shows how they went.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::apps::Apps;
use crate::files;
use crate::ops::{self, Job, Outcome, Undo};
use crate::pathbar::{self, PathBar};
use crate::places::{self, Location};
use crate::sidebar::{self, Sidebar};
use crate::view::View;
use crate::{clipboard, dialogs, properties, rename};

const SCHEMA: &str = "org.kestrel.Nest";
/// How often the progress of operations refreshes.
const PROGRESS_TICK: Duration = Duration::from_millis(100);
/// Keys that act on the items, only while the items have focus, so typing in a field
/// never trashes a file.
const ITEM_KEYS: [(&str, &str); 14] = [
    ("Delete", "win.trash"),
    ("KP_Delete", "win.trash"),
    ("<Shift>Delete", "win.delete"),
    ("<Shift>KP_Delete", "win.delete"),
    ("F2", "win.rename"),
    ("<Control>c", "win.copy"),
    ("<Control>x", "win.cut"),
    ("<Control>v", "win.paste"),
    ("<Control>d", "win.duplicate"),
    ("<Control>z", "win.undo"),
    ("<Alt>Return", "win.properties"),
    ("<Control>i", "win.properties"),
    ("<Control>Return", "win.open-new-window"),
    ("<Control>o", "win.open"),
];

pub struct Window {
    pub window: adw::ApplicationWindow,
    settings: gio::Settings,
    toasts: adw::ToastOverlay,
    sidebar: Rc<Sidebar>,
    path: Rc<PathBar>,
    tab_view: adw::TabView,
    tabs: RefCell<Vec<Rc<Tab>>>,
    apps: Rc<Apps>,
    content: gtk::Stack,
    search: gtk::SearchEntry,
    status: gtk::Label,
    space: gtk::Label,
    banner: adw::Banner,
    progress: gtk::MenuButton,
    progress_list: gtk::Box,
    progress_rows: RefCell<Vec<(Rc<ops::Task>, gtk::ProgressBar, gtk::Label)>>,
    pie: gtk::DrawingArea,
    can_write: Cell<bool>,
    ticking: Cell<bool>,
}

/// What each tab has of its own: its items, the place it shows and where it has been.
struct Tab {
    view: Rc<View>,
    page: adw::TabPage,
    location: RefCell<Location>,
    back: RefCell<Vec<Location>>,
    forward: RefCell<Vec<Location>>,
    /// Watches the folder shown, to leave it once it is gone.
    monitor: RefCell<Option<gio::FileMonitor>>,
}

impl Tab {
    /// Stops following the folder shown.
    fn stop(&self) {
        self.view.close();
        if let Some(monitor) = self.monitor.take() {
            monitor.cancel();
        }
    }
}

thread_local! {
    /// The windows open, to hand a tab from one to another.
    static WINDOWS: RefCell<Vec<Weak<Window>>> = RefCell::default();
}

/// Opens a window showing a folder.
pub fn open_folder(app: &adw::Application, folder: &gio::File) -> Rc<Window> {
    let window = Window::new(app, Location::Folder(folder.clone()));
    window.window.present();
    window
}

/// Opens a window for each folder.
pub fn open_folders(app: &adw::Application, folders: &[gio::File], startup: &str) {
    for folder in folders {
        let window = Window::new(app, Location::Folder(folder.clone()));
        present(&window, startup);
    }
}

/// Shows files in their folders, selected; a folder given alone opens.
pub fn reveal(app: &adw::Application, items: &[gio::File], startup: &str) {
    let mut groups: Vec<(gio::File, Vec<gio::File>)> = Vec::new();
    for item in items {
        let Some(parent) = item.parent() else {
            open_folders(app, std::slice::from_ref(item), startup);
            continue;
        };
        match groups.iter_mut().find(|(folder, _)| folder.equal(&parent)) {
            Some((_, files)) => files.push(item.clone()),
            None => groups.push((parent, vec![item.clone()])),
        }
    }
    for (folder, files) in groups {
        let window = Window::new(app, Location::Folder(folder));
        window.view().select_files(files);
        present(&window, startup);
    }
}

/// Files given on the command line or by another app: folders open, files show selected.
pub fn open_paths(app: &adw::Application, files: Vec<gio::File>) {
    let app = app.clone();
    // Nest stays up while it finds out what the files are.
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let mut folders = Vec::new();
        let mut items = Vec::new();
        for file in files {
            let kind = file
                .query_info_future(
                    "standard::type",
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await
                .map(|info| info.file_type());
            match kind {
                Ok(gio::FileType::Directory | gio::FileType::Mountable) | Err(_) => {
                    folders.push(file)
                }
                Ok(_) => items.push(file),
            }
        }
        open_folders(&app, &folders, "");
        if !items.is_empty() {
            reveal(&app, &items, "");
        }
    });
}

pub fn show_properties(app: &adw::Application, files: &[gio::File], startup: &str) {
    reveal(app, files, startup);
    if let Some(window) = app.active_window() {
        let action = window
            .downcast_ref::<adw::ApplicationWindow>()
            .and_then(|w| w.lookup_action("properties"));
        // The items are selected once listed; their properties follow.
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(action) = action {
                action.activate(None);
            }
        });
    }
}

fn present(window: &Window, startup: &str) {
    if !startup.is_empty() {
        window.window.set_startup_id(startup);
    }
    window.window.present();
}

impl Window {
    pub fn new(app: &adw::Application, location: Location) -> Rc<Self> {
        let settings = gio::Settings::new(SCHEMA);
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(settings.int("window-width"))
            .default_height(settings.int("window-height"))
            .maximized(settings.boolean("window-maximized"))
            .width_request(360)
            .height_request(300)
            .build();
        window.add_css_class("nest");

        let this = Rc::new_cyclic(|this: &Weak<Self>| {
            let sidebar = Sidebar::new(this.clone());
            let path = PathBar::new(this.clone());
            let tab_view = adw::TabView::new();
            // Tabs switch by the window's own keys, which work on the apps page too: the
            // tabs' are only heard while one of them has the keyboard.
            tab_view.remove_shortcuts(
                adw::TabViewShortcuts::CONTROL_TAB
                    | adw::TabViewShortcuts::CONTROL_SHIFT_TAB
                    | adw::TabViewShortcuts::CONTROL_PAGE_UP
                    | adw::TabViewShortcuts::CONTROL_PAGE_DOWN,
            );
            let apps = Apps::new(this.clone());
            let search = gtk::SearchEntry::builder()
                .placeholder_text("Search")
                .width_chars(16)
                .max_width_chars(22)
                .build();
            let status = gtk::Label::builder().xalign(0.0).hexpand(true).build();
            let space = gtk::Label::new(None);
            let pie = gtk::DrawingArea::builder()
                .content_width(16)
                .content_height(16)
                .build();
            let progress_list = gtk::Box::new(gtk::Orientation::Vertical, 12);
            progress_list.add_css_class("tasks");
            let progress = gtk::MenuButton::builder()
                .child(&pie)
                .popover(&gtk::Popover::builder().child(&progress_list).build())
                .visible(false)
                .build();
            let banner = adw::Banner::builder()
                .title("Items in the Trash can be restored until it is emptied")
                .button_label("Empty Trash")
                .action_name("win.empty-trash")
                .build();
            let content = gtk::Stack::new();
            content.add_named(&tab_view, Some("files"));
            content.add_named(&apps.widget, Some("apps"));
            Self {
                window,
                settings,
                toasts: adw::ToastOverlay::new(),
                sidebar,
                path,
                tab_view,
                tabs: RefCell::default(),
                apps,
                content,
                search,
                status,
                space,
                banner,
                progress,
                progress_list,
                progress_rows: RefCell::default(),
                pie,
                can_write: Cell::new(false),
                ticking: Cell::new(false),
            }
        });
        this.build();
        this.add_actions();
        this.apps.connect();
        this.connect();
        this.add_tab(location, true);
        WINDOWS.with_borrow_mut(|windows| {
            windows.retain(|window| window.strong_count() > 0);
            windows.push(Rc::downgrade(&this));
        });
        this
    }

    fn build(&self) {
        // The sidebar, with the window controls on top as in Finder.
        let sidebar_header = adw::HeaderBar::builder()
            .show_end_title_buttons(false)
            .show_title(false)
            .build();
        let sidebar_view = adw::ToolbarView::new();
        sidebar_view.add_top_bar(&sidebar_header);
        sidebar_view.set_content(Some(&self.sidebar.widget));

        let back = icon_button("go-previous-symbolic", "win.back");
        let forward = icon_button("go-next-symbolic", "win.forward");
        let history = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        history.add_css_class("linked");
        history.append(&back);
        history.append(&forward);
        let show_sidebar = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .visible(false)
            .build();

        let grid = gtk::ToggleButton::builder()
            .icon_name("view-grid-symbolic")
            .action_name("win.view")
            .action_target(&"grid".to_variant())
            .build();
        let list = gtk::ToggleButton::builder()
            .icon_name("view-list-symbolic")
            .action_name("win.view")
            .action_target(&"list".to_variant())
            .build();
        let views = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        views.add_css_class("linked");
        views.append(&grid);
        views.append(&list);

        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .title_widget(&self.path.widget)
            .build();
        header.pack_start(&show_sidebar);
        header.pack_start(&history);
        header.pack_end(&main_menu());
        header.pack_end(&self.search);
        header.pack_end(&views);
        header.pack_end(&self.progress);

        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        status_bar.add_css_class("statusbar");
        status_bar.append(&self.status);
        status_bar.append(&self.space);

        // Shows once there is more than one tab.
        let tab_bar = adw::TabBar::builder()
            .view(&self.tab_view)
            .autohide(true)
            .build();
        let content_view = adw::ToolbarView::new();
        content_view.add_top_bar(&header);
        content_view.add_top_bar(&tab_bar);
        content_view.add_top_bar(&self.banner);
        content_view.set_content(Some(&self.content));
        content_view.add_bottom_bar(&status_bar);

        let split = adw::OverlaySplitView::builder()
            .sidebar(&sidebar_view)
            .content(&content_view)
            .min_sidebar_width(180.0)
            .max_sidebar_width(230.0)
            .build();
        // Narrow windows tuck the sidebar away.
        split
            .bind_property("collapsed", &show_sidebar, "visible")
            .sync_create()
            .build();
        split
            .bind_property("collapsed", &header, "show-start-title-buttons")
            .sync_create()
            .build();
        split
            .bind_property("show-sidebar", &show_sidebar, "active")
            .sync_create()
            .bidirectional()
            .build();
        let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            620.0,
            adw::LengthUnit::Sp,
        ));
        breakpoint.add_setter(&split, "collapsed", Some(&true.to_value()));
        self.window.add_breakpoint(breakpoint);

        self.toasts.set_child(Some(&split));
        self.window.set_content(Some(&self.toasts));

        self.pie.set_draw_func(draw_pie);
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.tab_view.connect_selected_page_notify(move |_| {
            if let Some(window) = weak.upgrade()
                && !window.tabs.borrow().is_empty()
            {
                window.tab_switched();
            }
        });
        // A tab dragged here from another window.
        let weak = Rc::downgrade(self);
        self.tab_view.connect_page_attached(move |_, page, _| {
            if let Some(window) = weak.upgrade() {
                window.adopt_tab(page);
            }
        });
        let weak = Rc::downgrade(self);
        self.tab_view.connect_close_page(move |tab_view, page| {
            let Some(window) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            // The last tab goes with its window.
            if tab_view.n_pages() == 1 {
                tab_view.close_page_finish(page, false);
                window.window.close();
            } else {
                window.close_tab(page);
                tab_view.close_page_finish(page, true);
            }
            glib::Propagation::Stop
        });

        // The search field takes typing from anywhere in the window.
        self.search.set_key_capture_widget(Some(&self.window));
        // Escape leaves a search wherever the keyboard is: with nothing found, it is not
        // among the items.
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::NamedAction::new("win.stop-search")),
        ));
        self.window.add_controller(shortcuts);
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |search| {
            if let Some(window) = weak.upgrade() {
                match window.location() {
                    Location::Applications => window.apps.search(&search.text()),
                    Location::Folder(_) => window.view().search(&search.text()),
                }
                window.update_status();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |search| {
            search.set_text("");
            if let Some(window) = weak.upgrade() {
                window.focus_items();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_activate(move |_| {
            if let Some(window) = weak.upgrade() {
                window.focus_items();
            }
        });

        // Mouse back and forward buttons.
        let buttons = gtk::GestureClick::builder().button(0).build();
        buttons.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        buttons.connect_pressed(move |gesture, _, _, _| {
            let Some(window) = weak.upgrade() else {
                return;
            };
            match gesture.current_button() {
                8 => window.go_back(),
                9 => window.go_forward(),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        self.window.add_controller(buttons);

        let weak = Rc::downgrade(self);
        let clipboard = self.window.clipboard();
        clipboard.connect_changed(move |_| {
            if let Some(window) = weak.upgrade() {
                window.selection_changed();
            }
        });

        let weak = Rc::downgrade(self);
        ops::tasks().connect_changed(move || {
            let Some(window) = weak.upgrade() else {
                return false;
            };
            window.tasks_changed();
            true
        });

        // The keys that act on items work from inside the window only, so it is never left
        // with nothing focused, as it is when the focused item goes away.
        let weak = Rc::downgrade(self);
        self.window.connect_focus_widget_notify(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(window) = weak.upgrade()
                    && GtkWindowExt::focus(&window.window).is_none()
                {
                    window.focus_items();
                }
            });
        });

        // The window keeps itself alive until closed.
        let strong = RefCell::new(Some(Rc::clone(self)));
        self.window.connect_close_request(move |_| {
            if let Some(window) = strong.take() {
                window.save_state();
                window.sidebar.close();
                for tab in window.tabs.borrow().iter() {
                    tab.stop();
                }
            }
            glib::Propagation::Proceed
        });
    }

    fn save_state(&self) {
        let maximized = self.window.is_maximized();
        let _ = self.settings.set_boolean("window-maximized", maximized);
        if !maximized {
            let (width, height) = self.window.default_size();
            let _ = self.settings.set_int("window-width", width);
            let _ = self.settings.set_int("window-height", height);
        }
    }

    /// The tab shown.
    fn tab(&self) -> Rc<Tab> {
        let tabs = self.tabs.borrow();
        let selected = self.tab_view.selected_page();
        tabs.iter()
            .find(|tab| Some(&tab.page) == selected.as_ref())
            .or(tabs.first())
            .cloned()
            .expect("a window has a tab")
    }

    fn is_current(&self, tab: &Rc<Tab>) -> bool {
        Rc::ptr_eq(tab, &self.tab())
    }

    pub fn view(&self) -> Rc<View> {
        Rc::clone(&self.tab().view)
    }

    pub fn location(&self) -> Location {
        self.tab().location.borrow().clone()
    }

    pub fn search_text(&self) -> String {
        self.search.text().into()
    }

    fn focus_items(&self) {
        match self.location() {
            Location::Applications => self.apps.focus(),
            Location::Folder(_) => self.view().focus(),
        }
    }

    // Tabs.

    /// Opens a tab after the one shown, showing it at once if `select`.
    fn add_tab(self: &Rc<Self>, location: Location, select: bool) -> Rc<Tab> {
        let view = View::new(Rc::downgrade(self), &self.settings);
        let shortcuts = gtk::ShortcutController::new();
        for (keys, action) in ITEM_KEYS {
            shortcuts.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(keys),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        view.widget.add_controller(shortcuts);
        let page = match self.tab_view.selected_page() {
            Some(after) => self.tab_view.add_page(&view.widget, Some(&after)),
            None => self.tab_view.append(&view.widget),
        };
        let tab = Rc::new(Tab {
            view: Rc::clone(&view),
            page,
            location: RefCell::new(location.clone()),
            back: RefCell::default(),
            forward: RefCell::default(),
            monitor: RefCell::default(),
        });
        self.tabs.borrow_mut().push(Rc::clone(&tab));
        view.connect(&self.settings);
        self.show_in(&tab, location);
        if select {
            self.tab_view.set_selected_page(&tab.page);
        }
        tab
    }

    /// Opens folders in new tabs.
    pub fn open_tabs(self: &Rc<Self>, folders: &[gio::File], select: bool) {
        for folder in folders {
            self.add_tab(Location::Folder(folder.clone()), select);
        }
    }

    /// Takes over a tab whose page was dragged here from another window: its items,
    /// place and history come along.
    fn adopt_tab(self: &Rc<Self>, page: &adw::TabPage) {
        if self.tabs.borrow().iter().any(|tab| &tab.page == page) {
            return;
        }
        let others = WINDOWS.with_borrow(|windows| windows.clone());
        let tab = others
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|other| !Rc::ptr_eq(other, self))
            .find_map(|other| {
                let mut tabs = other.tabs.borrow_mut();
                let index = tabs.iter().position(|tab| &tab.page == page)?;
                Some(tabs.remove(index))
            });
        // A page being added by this window itself gets its tab right after.
        let Some(tab) = tab else {
            return;
        };
        tab.view.set_window(Rc::downgrade(self));
        self.tabs.borrow_mut().push(Rc::clone(&tab));
        // The folder is watched for this window now.
        let location = tab.location.borrow().clone();
        if let Location::Folder(folder) = &location {
            if let Some(monitor) = tab.monitor.take() {
                monitor.cancel();
            }
            self.watch(&tab, folder);
        }
        if self.is_current(&tab) {
            self.chrome();
        }
    }

    /// Shows the tab after the one shown (`step` 1) or before it (-1), going round.
    fn step_tab(&self, step: i32) {
        let pages = self.tab_view.n_pages();
        if let Some(selected) = self.tab_view.selected_page() {
            let position = self.tab_view.page_position(&selected);
            let next = (position + step).rem_euclid(pages);
            self.tab_view
                .set_selected_page(&self.tab_view.nth_page(next));
        }
    }

    /// Brings the header, sidebar and status in line with the tab shown.
    fn tab_switched(self: &Rc<Self>) {
        let current = self.tab();
        // A search belongs to the tab it was typed in.
        for tab in self.tabs.borrow().iter() {
            if !Rc::ptr_eq(tab, &current) && tab.view.is_searching() {
                tab.view.search("");
            }
        }
        self.chrome();
    }

    fn close_tab(self: &Rc<Self>, page: &adw::TabPage) {
        let tab = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(index) = tabs.iter().position(|tab| &tab.page == page) else {
                return;
            };
            tabs.remove(index)
        };
        tab.stop();
    }

    // Navigation.

    pub fn go(self: &Rc<Self>, location: Location) {
        self.go_in(&self.tab(), location);
    }

    fn go_in(self: &Rc<Self>, tab: &Rc<Tab>, location: Location) {
        if *tab.location.borrow() == location {
            if self.is_current(tab) {
                self.search.set_text("");
            }
            return;
        }
        let previous = tab.location.borrow().clone();
        tab.back.borrow_mut().push(previous);
        tab.forward.borrow_mut().clear();
        self.show_in(tab, location);
    }

    fn go_back(self: &Rc<Self>) {
        let tab = self.tab();
        let Some(location) = tab.back.borrow_mut().pop() else {
            return;
        };
        let left = self.location();
        tab.forward.borrow_mut().push(left.clone());
        self.show_in(&tab, location);
        self.select_child(&left);
    }

    fn go_forward(self: &Rc<Self>) {
        let tab = self.tab();
        let Some(location) = tab.forward.borrow_mut().pop() else {
            return;
        };
        tab.back.borrow_mut().push(self.location());
        self.show_in(&tab, location);
    }

    fn go_up(self: &Rc<Self>) {
        let Some(folder) = self.location().folder().cloned() else {
            return;
        };
        if let Some(parent) = folder.parent() {
            self.go(Location::Folder(parent));
            self.select_child(&Location::Folder(folder));
        }
    }

    /// After going up or back, selects the folder the window came from.
    fn select_child(&self, left: &Location) {
        if let (Some(left), Some(shown)) = (left.folder(), self.location().folder().cloned())
            && left.parent().is_some_and(|parent| parent.equal(&shown))
        {
            self.view().select_files(vec![left.clone()]);
        }
    }

    /// Shows a place in a tab without touching its history.
    fn show_in(self: &Rc<Self>, tab: &Rc<Tab>, location: Location) {
        tab.location.replace(location.clone());
        tab.page.set_title(&location.title());
        let icon = match &location {
            Location::Applications => "view-app-grid-symbolic",
            Location::Folder(folder) => places::icon(folder),
        };
        tab.page.set_icon(Some(&gio::ThemedIcon::new(icon)));
        if let Some(monitor) = tab.monitor.take() {
            monitor.cancel();
        }
        if let Location::Folder(folder) = &location {
            tab.view.show(folder);
            self.watch(tab, folder);
        }
        if self.is_current(tab) {
            self.chrome();
        }
    }

    /// Shows the place of the tab shown in the header, sidebar and status.
    fn chrome(self: &Rc<Self>) {
        let location = self.location();
        if !self.search.text().is_empty() {
            self.search.set_text("");
        }
        self.window.set_title(Some(&location.title()));
        self.sidebar.select(&location);
        self.path.set_location(&location);
        match &location {
            Location::Applications => {
                self.content.set_visible_child_name("apps");
                self.apps.search("");
                self.space.set_text("");
                self.can_write.set(false);
            }
            Location::Folder(folder) => {
                self.content.set_visible_child_name("files");
                self.check_folder(folder);
            }
        }
        self.trash_changed();
        self.update_history();
        self.update_status();
        self.focus_items();
    }

    /// Leaves a folder that is deleted or unmounted for the nearest one still there.
    fn watch(self: &Rc<Self>, tab: &Rc<Tab>, folder: &gio::File) {
        let Ok(monitor) =
            folder.monitor(gio::FileMonitorFlags::WATCH_MOUNTS, gio::Cancellable::NONE)
        else {
            return;
        };
        let weak = Rc::downgrade(self);
        let weak_tab = Rc::downgrade(tab);
        monitor.connect_changed(move |_, file, _, event| {
            let gone = matches!(
                event,
                gio::FileMonitorEvent::Deleted
                    | gio::FileMonitorEvent::Unmounted
                    | gio::FileMonitorEvent::MovedOut
            );
            let (Some(window), Some(tab)) = (weak.upgrade(), weak_tab.upgrade()) else {
                return;
            };
            let shown = tab.location.borrow().folder().cloned();
            if gone && shown.is_some_and(|shown| shown.equal(file)) {
                let mut folder = file.clone();
                while !folder.query_exists(gio::Cancellable::NONE) {
                    match folder.parent() {
                        Some(parent) => folder = parent,
                        None => {
                            folder = places::home();
                            break;
                        }
                    }
                }
                window.go_in(&tab, Location::Folder(folder));
            }
        });
        tab.monitor.replace(Some(monitor));
    }

    /// Whether files can be added to the folder, and how much room is left.
    fn check_folder(self: &Rc<Self>, folder: &gio::File) {
        self.can_write.set(false);
        self.space.set_text("");
        let weak = Rc::downgrade(self);
        let folder = folder.clone();
        glib::spawn_future_local(async move {
            let writable = folder
                .query_info_future(
                    "access::can-write",
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await
                .is_ok_and(|info| info.boolean("access::can-write"));
            let free = if places::in_trash(&folder) {
                None
            } else {
                folder
                    .query_filesystem_info_future("filesystem::free", glib::Priority::LOW)
                    .await
                    .ok()
                    .filter(|info| info.has_attribute("filesystem::free"))
                    .map(|info| info.attribute_uint64("filesystem::free"))
            };
            let Some(window) = weak.upgrade() else {
                return;
            };
            if window
                .location()
                .folder()
                .is_some_and(|shown| shown.equal(&folder))
            {
                window.can_write.set(writable && !places::in_trash(&folder));
                window.space.set_text(
                    &free
                        .map(|free| format!("{} available", glib::format_size(free)))
                        .unwrap_or_default(),
                );
            }
        });
    }

    fn update_history(&self) {
        let enable = |name: &str, on: bool| {
            if let Some(action) = self
                .window
                .lookup_action(name)
                .and_downcast::<gio::SimpleAction>()
            {
                action.set_enabled(on);
            }
        };
        let tab = self.tab();
        enable("back", !tab.back.borrow().is_empty());
        enable("forward", !tab.forward.borrow().is_empty());
        enable(
            "up",
            self.location()
                .folder()
                .is_some_and(|folder| folder.parent().is_some() && !places::is_trash(folder)),
        );
    }

    /// Goes to a typed path or address: a folder opens, a file shows selected.
    pub fn go_to_text(self: &Rc<Self>, text: &str) {
        let Some(file) = pathbar::parse(text, self.location().folder()) else {
            self.path.reject();
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let info = file
                .query_info_future(
                    "standard::type",
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await;
            let Some(window) = weak.upgrade() else {
                return;
            };
            match info {
                Ok(info) if files::is_folder(&info) => window.go(Location::Folder(file)),
                Ok(_) => {
                    if let Some(parent) = file.parent() {
                        window.go(Location::Folder(parent));
                        window.view().select_files(vec![file]);
                    }
                }
                Err(err) if err.matches(gio::IOErrorEnum::NotMounted) => {
                    window.go(Location::Folder(file.clone()));
                }
                Err(_) => window.path.reject(),
            }
        });
    }

    // Drives.

    fn mount_operation(&self) -> gio::MountOperation {
        gtk::MountOperation::new(Some(&self.window)).upcast()
    }

    /// Mounts the drive or share a folder is on, then shows the folder.
    pub fn mount(self: &Rc<Self>, folder: &gio::File) {
        let weak = Rc::downgrade(self);
        let target = folder.clone();
        folder.mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&self.mount_operation()),
            gio::Cancellable::NONE,
            move |result| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(()) => window.view().show(&target),
                    Err(err) if err.matches(gio::IOErrorEnum::FailedHandled) => window.go_back(),
                    Err(err) => window.toast(&format!("Couldn't connect: {}", err.message())),
                }
            },
        );
    }

    pub fn mount_volume(self: &Rc<Self>, volume: &gio::Volume) {
        let weak = Rc::downgrade(self);
        let mounted = volume.clone();
        volume.mount(
            gio::MountMountFlags::NONE,
            Some(&self.mount_operation()),
            gio::Cancellable::NONE,
            move |result| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                match (result, mounted.get_mount()) {
                    (Ok(()), Some(mount)) => window.go(Location::Folder(mount.root())),
                    (Err(err), _) if !err.matches(gio::IOErrorEnum::FailedHandled) => {
                        window.toast(&format!(
                            "Couldn't open “{}”: {}",
                            mounted.name(),
                            err.message()
                        ));
                    }
                    _ => {}
                }
            },
        );
    }

    pub fn eject(self: &Rc<Self>, mount: &gio::Mount) {
        let root = mount.root();
        if self
            .location()
            .folder()
            .is_some_and(|folder| folder.equal(&root) || folder.has_prefix(&root))
        {
            self.go(Location::Folder(places::home()));
        }
        let weak = Rc::downgrade(self);
        let name = mount.name();
        let done = move |result: Result<(), glib::Error>| {
            if let (Err(err), Some(window)) = (result, weak.upgrade())
                && !err.matches(gio::IOErrorEnum::FailedHandled)
            {
                window.toast(&format!("Couldn't eject “{name}”: {}", err.message()));
            }
        };
        let operation = self.mount_operation();
        if mount.can_eject() {
            mount.eject_with_operation(
                gio::MountUnmountFlags::NONE,
                Some(&operation),
                gio::Cancellable::NONE,
                done,
            );
        } else {
            mount.unmount_with_operation(
                gio::MountUnmountFlags::NONE,
                Some(&operation),
                gio::Cancellable::NONE,
                done,
            );
        }
    }

    // What the window shows about itself.

    pub fn update_status(&self) {
        let text = match self.location() {
            Location::Applications => count(self.apps.count(), "app", "apps"),
            Location::Folder(_) if self.view().is_loading() && self.view().count() == 0 => {
                "Loading…".into()
            }
            Location::Folder(_) => {
                let selected = self.view().selection.selection().size();
                if selected > 0 {
                    format!("{selected} of {} selected", self.view().count())
                } else {
                    count(self.view().count(), "item", "items")
                }
            }
        };
        self.status.set_text(&text);
        self.trash_changed();
    }

    pub fn selection_changed(&self) {
        self.update_status();
    }

    /// Shows the Trash's banner while it has something in it.
    pub fn trash_changed(&self) {
        let in_trash = self.location().folder().is_some_and(places::is_trash);
        self.banner
            .set_revealed(in_trash && self.view().count() > 0 && !self.view().is_searching());
    }

    pub fn toast(&self, title: &str) {
        self.toasts.add_toast(adw::Toast::new(title));
    }

    fn tasks_changed(self: &Rc<Self>) {
        let tasks = ops::tasks().shown();
        self.progress.set_visible(!tasks.is_empty());
        while let Some(child) = self.progress_list.first_child() {
            self.progress_list.remove(&child);
        }
        let mut rows = Vec::new();
        for task in tasks {
            let title = gtk::Label::builder()
                .label(&task.title)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(36)
                .build();
            let detail = gtk::Label::builder().xalign(0.0).build();
            detail.add_css_class("dim-label");
            detail.add_css_class("caption");
            let bar = gtk::ProgressBar::new();
            let text = gtk::Box::new(gtk::Orientation::Vertical, 4);
            text.set_hexpand(true);
            text.append(&title);
            text.append(&bar);
            text.append(&detail);
            let cancel = gtk::Button::from_icon_name("window-close-symbolic");
            cancel.add_css_class("flat");
            cancel.add_css_class("circular");
            cancel.set_valign(gtk::Align::Center);
            let stopped = Rc::clone(&task);
            cancel.connect_clicked(move |button| {
                stopped.cancel();
                button.set_sensitive(false);
            });
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.append(&text);
            row.append(&cancel);
            self.progress_list.append(&row);
            rows.push((task, bar, detail));
        }
        let running = !rows.is_empty();
        self.progress_rows.replace(rows);
        self.refresh_progress();
        if running && !self.ticking.replace(true) {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local(PROGRESS_TICK, move || {
                let Some(window) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if window.progress_rows.borrow().is_empty() {
                    window.ticking.set(false);
                    return glib::ControlFlow::Break;
                }
                window.refresh_progress();
                glib::ControlFlow::Continue
            });
            // The pie redraws with the screen, so its arc turns smoothly.
            self.pie.add_tick_callback(|pie, _| {
                pie.queue_draw();
                if ops::tasks().shown().is_empty() {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        }
    }

    fn refresh_progress(&self) {
        for (task, bar, detail) in self.progress_rows.borrow().iter() {
            match task.fraction.get() {
                Some(fraction) => bar.set_fraction(fraction),
                None => bar.pulse(),
            }
            detail.set_text(&task.detail.borrow());
        }
    }

    // Opening.

    /// Opens items: folders in this window (or new ones), files in their apps.
    pub fn open(self: &Rc<Self>, items: &[gio::FileInfo], new_window: bool) {
        let folders: Vec<gio::File> = items
            .iter()
            .filter(|info| files::is_folder(info))
            .filter_map(files::target)
            .collect();
        match folders.as_slice() {
            [folder] if !new_window => self.go(Location::Folder(folder.clone())),
            _ => {
                if let Some(app) = self.application() {
                    for folder in &folders {
                        open_folder(&app, folder);
                    }
                }
            }
        }
        for info in items.iter().filter(|info| !files::is_folder(info)) {
            let Some(file) = files::file(info) else {
                continue;
            };
            if places::in_trash(&file) {
                self.toast(&format!(
                    "Restore “{}” from the Trash to open it",
                    info.display_name()
                ));
                continue;
            }
            let content_type = files::content_type(info).unwrap_or_default();
            if files::is_archive(&content_type)
                && gio::AppInfo::default_for_type(&content_type, false).is_none()
            {
                self.extract(vec![file]);
                continue;
            }
            // Rather than a list of no apps, with a store that is not there.
            if gio::AppInfo::all_for_type(&content_type).is_empty() {
                dialogs::cannot_open(&self.window, &info.display_name(), &content_type);
                continue;
            }
            self.launch_file(&file, false);
        }
    }

    /// Opens a file in its default app, or asks which app to use.
    fn launch_file(self: &Rc<Self>, file: &gio::File, always_ask: bool) {
        let weak = Rc::downgrade(self);
        let name = places::name(file);
        if !always_ask {
            // Straight to the default app: the portal would ask which app to use until one
            // has been picked a few times.
            let context = WidgetExt::display(&self.window).app_launch_context();
            gio::AppInfo::launch_default_for_uri_async(
                &file.uri(),
                Some(&context),
                gio::Cancellable::NONE,
                move |result| {
                    if let (Err(err), Some(window)) = (result, weak.upgrade()) {
                        window.toast(&format!("Couldn't open “{name}”: {}", err.message()));
                    }
                },
            );
            return;
        }
        let launcher = gtk::FileLauncher::new(Some(file));
        launcher.set_always_ask(true);
        launcher.launch(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let (Err(err), Some(window)) = (result, weak.upgrade())
                && !err.matches(gtk::DialogError::Dismissed)
                && !err.matches(gtk::DialogError::Cancelled)
            {
                window.toast(&format!("Couldn't open “{name}”: {}", err.message()));
            }
        });
    }

    /// Opens the terminal in a folder.
    fn open_terminal(&self, folder: &gio::File) {
        let Some(path) = folder.path() else {
            return;
        };
        let Some(terminal) = terminal() else {
            self.toast("No terminal app is installed");
            return;
        };
        let Ok(argv) = glib::shell_parse_argv(terminal.commandline().unwrap_or_default()) else {
            return;
        };
        // The app's own placeholders for files and the like have nothing to stand for.
        let argv: Vec<&std::ffi::OsStr> = argv
            .iter()
            .filter(|arg| !arg.to_string_lossy().starts_with('%'))
            .map(|arg| arg.as_os_str())
            .collect();
        // Terminals start in the folder they are started from, a running one too.
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        launcher.set_cwd(&path);
        if let Some(display) = gdk::Display::default()
            && let Some(token) = display
                .app_launch_context()
                .startup_notify_id(Some(&terminal), &[])
        {
            launcher.setenv("XDG_ACTIVATION_TOKEN", &token, true);
        }
        if let Err(err) = launcher.spawn(&argv) {
            self.toast(&format!(
                "Couldn't open {}: {}",
                terminal.display_name(),
                err.message()
            ));
        }
    }

    pub fn launch_app(&self, app: &gio::AppInfo) {
        let context = gdk::Display::default().map(|display| display.app_launch_context());
        if let Err(err) = app.launch(&[], context.as_ref()) {
            self.toast(&format!(
                "Couldn't open {}: {}",
                app.display_name(),
                err.message()
            ));
        }
    }

    fn application(&self) -> Option<adw::Application> {
        self.window.application().and_downcast()
    }

    // File operations.

    fn run(
        self: &Rc<Self>,
        job: Job,
        keep_undo: bool,
        done: impl FnOnce(&Rc<Self>, Outcome) + 'static,
    ) {
        let parent = self.window.downgrade();
        let weak = Rc::downgrade(self);
        ops::run(
            job,
            async move |conflict| {
                dialogs::conflict(parent.upgrade().map(|w| w.upcast()), conflict).await
            },
            move |mut outcome| {
                let undo = outcome.undo.take();
                if keep_undo && undo.is_some() {
                    ops::set_undo(undo);
                }
                let Some(window) = weak.upgrade() else {
                    return;
                };
                if !outcome.errors.is_empty() {
                    dialogs::errors(
                        &window.window,
                        "Some items couldn't be handled",
                        &outcome.errors,
                    );
                }
                // Search results do not follow their files.
                window.view().restart_search();
                done(&window, outcome);
            },
        );
    }

    /// Selects what an operation made, if the window shows where it is.
    fn select_created(&self, outcome: &Outcome) {
        let Some(folder) = self.location().folder().cloned() else {
            return;
        };
        let here: Vec<gio::File> = outcome
            .created
            .iter()
            .filter(|file| file.parent().is_some_and(|parent| parent.equal(&folder)))
            .cloned()
            .collect();
        if !here.is_empty() {
            self.view().select_files(here);
        }
    }

    /// Moves or copies files into a folder, or to the Trash when dropped there.
    pub fn transfer(self: &Rc<Self>, sources: Vec<gio::File>, folder: &gio::File, moving: bool) {
        if places::in_trash(folder) {
            if places::is_trash(folder) {
                self.trash_files(sources);
            }
            return;
        }
        let job = if moving {
            Job::Move {
                sources,
                folder: folder.clone(),
            }
        } else {
            Job::Copy {
                sources,
                folder: folder.clone(),
            }
        };
        self.run(job, true, |window, outcome| window.select_created(&outcome));
    }

    pub fn trash_files(self: &Rc<Self>, files: Vec<gio::File>) {
        if files.is_empty() {
            return;
        }
        if files.iter().any(places::in_trash) {
            self.delete_files(files);
            return;
        }
        self.run(Job::Trash(files), true, |window, outcome| {
            if !outcome.untrashable.is_empty() {
                window.offer_delete(outcome.untrashable);
            }
        });
    }

    fn offer_delete(self: &Rc<Self>, files: Vec<gio::File>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let heading = format!("Delete {} permanently?", files::describe(&files));
            let body = "This drive has no Trash, so the items can't be moved to it. Deleting them can't be undone.";
            if dialogs::confirm(&window.window, &heading, body, "Delete").await {
                window.run(Job::Delete(files), false, |_, _| {});
            }
        });
    }

    fn delete_files(self: &Rc<Self>, files: Vec<gio::File>) {
        if files.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let heading = format!("Delete {} permanently?", files::describe(&files));
            if dialogs::confirm(&window.window, &heading, "This can't be undone.", "Delete").await {
                window.run(Job::Delete(files), false, |_, _| {});
            }
        });
    }

    fn empty_trash(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(window) = weak.upgrade() else {
                return;
            };
            let body = "All items in the Trash will be deleted permanently. This can't be undone.";
            if dialogs::confirm(&window.window, "Empty the Trash?", body, "Empty Trash").await {
                window.run(Job::EmptyTrash, false, |_, _| {});
            }
        });
    }

    fn extract(self: &Rc<Self>, archives: Vec<gio::File>) {
        for archive in archives {
            let Some(folder) = archive.parent() else {
                continue;
            };
            self.run(Job::Extract { archive, folder }, true, |window, outcome| {
                window.select_created(&outcome);
            });
        }
    }

    async fn paste(self: &Rc<Self>) {
        let Some(folder) = self.location().folder().cloned() else {
            return;
        };
        if !self.can_write.get() || self.view().is_searching() {
            return;
        }
        let clipboard = self.window.clipboard();
        let Some((files, cut)) = clipboard::get(&clipboard).await else {
            return;
        };
        if cut {
            clipboard.set_content(None::<&gdk::ContentProvider>).ok();
        }
        self.transfer(files, &folder, cut);
    }

    async fn new_item(self: &Rc<Self>, kind: NewItem) {
        let Some(folder) = self.location().folder().cloned() else {
            return;
        };
        if !self.can_write.get() {
            return;
        }
        let is_folder = matches!(kind, NewItem::Folder);
        let template_name = match &kind {
            NewItem::Template(template) => {
                template.basename().map(|name| name.display().to_string())
            }
            _ => None,
        };
        let (heading, initial) = match &kind {
            NewItem::Folder => ("New Folder", "New Folder"),
            NewItem::TextFile => ("New Text File", "Untitled.txt"),
            NewItem::Template(_) => ("New Document", template_name.as_deref().unwrap_or_default()),
        };
        let initial = ops::unique(&folder, initial, is_folder, "");
        let initial = initial
            .basename()
            .map(|name| name.display().to_string())
            .unwrap_or_default();
        let name = dialogs::name(
            &self.window,
            heading,
            "Create",
            &folder,
            &initial,
            None,
            is_folder,
        )
        .await;
        self.view().focus();
        let Some(name) = name else {
            return;
        };
        let file = folder.child(&name);
        let made = match &kind {
            NewItem::Folder => file.make_directory_future(glib::Priority::DEFAULT).await,
            NewItem::TextFile => file
                .create_future(gio::FileCreateFlags::NONE, glib::Priority::DEFAULT)
                .await
                .map(|_| ()),
            NewItem::Template(template) => {
                template
                    .copy_future(&file, gio::FileCopyFlags::NONE, glib::Priority::DEFAULT)
                    .0
                    .await
            }
        };
        match made {
            Ok(()) => {
                ops::set_undo(Some(Undo::Trash(vec![file.clone()])));
                self.view().select_files(vec![file]);
            }
            Err(err) => self.toast(&format!("Couldn't create “{name}”: {}", err.message())),
        }
    }

    async fn rename(self: &Rc<Self>) {
        let selected = self.view().selected();
        if selected.len() > 1 {
            self.rename_many(&selected).await;
            return;
        }
        let [info] = selected.as_slice() else {
            return;
        };
        let (Some(file), Some(folder)) = (
            files::file(info),
            files::file(info).and_then(|f| f.parent()),
        ) else {
            return;
        };
        let current = info
            .attribute_string("standard::edit-name")
            .unwrap_or_else(|| info.display_name());
        let name = dialogs::name(
            &self.window,
            "Rename",
            "Rename",
            &folder,
            &current,
            Some(&current),
            files::is_folder(info),
        )
        .await;
        self.view().focus();
        let Some(name) = name else {
            return;
        };
        if name == current {
            return;
        }
        match file
            .set_display_name_future(&name, glib::Priority::DEFAULT)
            .await
        {
            Ok(renamed) => {
                ops::set_undo(Some(Undo::Rename(vec![(
                    renamed.clone(),
                    current.to_string(),
                )])));
                self.view().restart_search();
                self.view().select_files(vec![renamed]);
            }
            Err(err) => self.toast(&format!("Couldn't rename “{current}”: {}", err.message())),
        }
    }

    async fn rename_many(self: &Rc<Self>, selected: &[gio::FileInfo]) {
        if selected
            .iter()
            .filter_map(files::file)
            .any(|file| places::in_trash(&file))
        {
            return;
        }
        let items = selected
            .iter()
            .filter_map(|info| {
                Some(rename::Item {
                    file: files::file(info)?,
                    name: info
                        .attribute_string("standard::edit-name")
                        .unwrap_or_else(|| info.display_name())
                        .into(),
                    is_folder: files::is_folder(info),
                })
            })
            .collect();
        let pairs = rename::many(&self.window, items).await;
        self.view().focus();
        if let Some(pairs) = pairs.filter(|pairs| !pairs.is_empty()) {
            self.run(Job::Rename(pairs), true, |window, outcome| {
                window.select_created(&outcome);
            });
        }
    }

    async fn undo(self: &Rc<Self>) {
        let Some(undo) = ops::take_undo() else {
            return;
        };
        let select = |window: &Rc<Self>, outcome: Outcome| window.select_created(&outcome);
        match undo {
            Undo::Untrash(files) => self.run(Job::Untrash(files), false, select),
            Undo::MoveBack(pairs) => self.run(Job::MoveBack(pairs), false, select),
            Undo::Trash(files) => self.run(Job::Trash(files), false, |_, _| {}),
            Undo::Rename(pairs) => self.run(Job::Rename(pairs), false, select),
        }
    }

    // Menus.

    /// What can be done with the selected items.
    pub fn item_menu(&self) -> Option<gio::Menu> {
        let infos = self.view().selected();
        let first = infos.first()?;
        let menu = gio::Menu::new();
        let section = |items: &[(&str, &str, Option<&str>)]| {
            let section = gio::Menu::new();
            for (label, action, keys) in items {
                section.append_item(&menu_item(label, action, *keys));
            }
            section
        };
        let in_trash = files::file(first).is_some_and(|file| places::in_trash(&file));
        if in_trash {
            menu.append_section(None, &section(&[("Restore", "win.restore", None)]));
            menu.append_section(
                None,
                &section(&[("Delete Permanently…", "win.delete", Some("<Shift>Delete"))]),
            );
            return Some(menu);
        }
        let all_folders = infos.iter().all(files::is_folder);
        let single = infos.len() == 1;

        let open = gio::Menu::new();
        open.append_item(&menu_item("Open", "win.open", None));
        if all_folders {
            open.append_item(&menu_item("Open in New Tab", "win.open-new-tab", None));
            open.append_item(&menu_item(
                "Open in New Window",
                "win.open-new-window",
                Some("<Control>Return"),
            ));
        } else if single && let Some(content_type) = files::content_type(first) {
            let with = gio::Menu::new();
            for app in gio::AppInfo::recommended_for_type(&content_type) {
                if let Some(id) = app.id() {
                    let item = gio::MenuItem::new(Some(&app.display_name()), None);
                    item.set_action_and_target_value(Some("win.open-with"), Some(&id.to_variant()));
                    with.append_item(&item);
                }
            }
            let other = gio::Menu::new();
            other.append(Some("Other App…"), Some("win.open-with-other"));
            with.append_section(None, &other);
            open.append_submenu(Some("Open With"), &with);
        }
        if self.view().is_searching() {
            open.append_item(&menu_item(
                "Show in Enclosing Folder",
                "win.open-location",
                None,
            ));
        }
        menu.append_section(None, &open);

        let mut edit = vec![
            ("Cut", "win.cut", Some("<Control>x")),
            ("Copy", "win.copy", Some("<Control>c")),
            ("Duplicate", "win.duplicate", Some("<Control>d")),
        ];
        edit.push(("Rename…", "win.rename", Some("F2")));
        menu.append_section(None, &section(&edit));

        let local = infos
            .iter()
            .filter_map(files::file)
            .all(|file| file.path().is_some());
        let mut more = Vec::new();
        if local {
            more.push(("Compress", "win.compress", None));
        }
        let archives = infos
            .iter()
            .all(|info| files::content_type(info).is_some_and(|ct| files::is_archive(&ct)));
        if local && archives {
            more.push(("Extract Here", "win.extract", None));
        }
        if single && all_folders && local {
            more.push(("Open in Terminal", "win.open-terminal", None));
            more.push(("Add to Sidebar", "win.add-bookmark", None));
        }
        if !more.is_empty() {
            menu.append_section(None, &section(&more));
        }
        menu.append_section(
            None,
            &section(&[("Move to Trash", "win.trash", Some("Delete"))]),
        );
        menu.append_section(
            None,
            &section(&[("Properties", "win.properties", Some("<Control>i"))]),
        );
        Some(menu)
    }

    /// What can be done in the folder itself.
    pub fn background_menu(&self) -> Option<gio::Menu> {
        let folder = self.location().folder().cloned()?;
        let menu = gio::Menu::new();
        if places::is_trash(&folder) {
            if self.view().count() > 0 {
                menu.append(Some("Empty Trash…"), Some("win.empty-trash"));
            }
            return (menu.n_items() > 0).then_some(menu);
        }
        if self.view().is_searching() {
            menu.append_item(&menu_item(
                "Select All",
                "win.select-all",
                Some("<Control>a"),
            ));
            return Some(menu);
        }
        if self.can_write.get() {
            let new = gio::Menu::new();
            new.append_item(&menu_item(
                "New Folder",
                "win.new-folder",
                Some("<Control><Shift>n"),
            ));
            new.append(Some("New Text File"), Some("win.new-file"));
            if let Some(templates) = templates_menu() {
                new.append_submenu(Some("New Document"), &templates);
            }
            menu.append_section(None, &new);
            if clipboard::has_files(&self.window.clipboard()) {
                let paste = gio::Menu::new();
                paste.append_item(&menu_item("Paste", "win.paste", Some("<Control>v")));
                menu.append_section(None, &paste);
            }
        }
        let select = gio::Menu::new();
        select.append_item(&menu_item(
            "Select All",
            "win.select-all",
            Some("<Control>a"),
        ));
        menu.append_section(None, &select);
        menu.append_section(None, &view_options());
        let folder_section = gio::Menu::new();
        if !places::in_trash(&folder) && folder.path().is_some() {
            folder_section.append(Some("Open in Terminal"), Some("win.open-terminal"));
            folder_section.append(Some("Add to Sidebar"), Some("win.add-folder-bookmark"));
        }
        folder_section.append_item(&menu_item(
            "Properties",
            "win.properties",
            Some("<Control>i"),
        ));
        menu.append_section(None, &folder_section);
        Some(menu)
    }

    // Actions.

    fn add_actions(self: &Rc<Self>) {
        let action = |name: &str, f: fn(&Rc<Self>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(window) = weak.upgrade() {
                    f(&window);
                }
            });
            self.window.add_action(&action);
        };
        let with_string = |name: &str, f: fn(&Rc<Self>, &str)| {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, value| {
                if let (Some(window), Some(value)) = (
                    weak.upgrade(),
                    value.and_then(|v| v.str().map(str::to_owned)),
                ) {
                    f(&window, &value);
                }
            });
            self.window.add_action(&action);
        };
        action("back", |w| w.go_back());
        action("forward", |w| w.go_forward());
        action("up", |w| w.go_up());
        action("home", |w| w.go(Location::Folder(places::home())));
        action("location", |w| w.path.edit());
        action("search", |w| {
            w.search.grab_focus();
        });
        action("close", |w| {
            if let Some(page) = w.tab_view.selected_page() {
                w.tab_view.close_page(&page);
            }
        });
        action("next-tab", |w| w.step_tab(1));
        action("previous-tab", |w| w.step_tab(-1));
        action("new-tab", |w| {
            w.add_tab(w.location(), true);
        });
        action("open-new-tab", |w| {
            let folders: Vec<gio::File> = w
                .view()
                .selected()
                .iter()
                .filter(|info| files::is_folder(info))
                .filter_map(files::target)
                .collect();
            w.open_tabs(&folders, true);
        });
        action("stop-search", |w| {
            w.search.set_text("");
            w.focus_items();
        });
        action("open", |w| {
            let items = w.view().selected();
            w.open(&items, false);
        });
        action("open-new-window", |w| {
            let items = w.view().selected();
            w.open(&items, true);
        });
        with_string("open-with", |w, id| {
            let Some(app) = gio::AppInfo::all()
                .into_iter()
                .find(|app| app.id().as_deref() == Some(id))
            else {
                return;
            };
            let files = w.view().selected_files();
            let context = gdk::Display::default().map(|display| display.app_launch_context());
            if let Err(err) = app.launch(&files, context.as_ref()) {
                w.toast(&format!(
                    "Couldn't open with {}: {}",
                    app.display_name(),
                    err.message()
                ));
            }
        });
        action("open-with-other", |w| {
            if let Some(file) = w.view().selected_files().first() {
                w.launch_file(file, true);
            }
        });
        action("open-location", |w| {
            let files = w.view().selected_files();
            if let Some(parent) = files.first().and_then(|file| file.parent()) {
                w.go(Location::Folder(parent));
                w.view().select_files(files);
            }
        });
        with_string("open-place", |w, uri| {
            if let Some(app) = w.application() {
                open_folder(&app, &gio::File::for_uri(uri));
            }
        });
        action("new-folder", |w| {
            let w = Rc::clone(w);
            glib::spawn_future_local(async move { w.new_item(NewItem::Folder).await });
        });
        action("new-file", |w| {
            let w = Rc::clone(w);
            glib::spawn_future_local(async move { w.new_item(NewItem::TextFile).await });
        });
        with_string("new-from-template", |w, uri| {
            let w = Rc::clone(w);
            let template = gio::File::for_uri(uri);
            glib::spawn_future_local(async move { w.new_item(NewItem::Template(template)).await });
        });
        action("open-terminal", |w| {
            let selected = w.view().selected();
            let folder = match selected.as_slice() {
                [info] if files::is_folder(info) => files::target(info),
                _ => w.location().folder().cloned(),
            };
            if let Some(folder) = folder {
                w.open_terminal(&folder);
            }
        });
        action("zoom-in", |w| w.view().zoom(1));
        action("zoom-out", |w| w.view().zoom(-1));
        action("zoom-reset", |w| w.view().zoom(0));
        action("rename", |w| {
            let w = Rc::clone(w);
            glib::spawn_future_local(async move { w.rename().await });
        });
        action("paste", |w| {
            let w = Rc::clone(w);
            glib::spawn_future_local(async move { w.paste().await });
        });
        action("undo", |w| {
            let w = Rc::clone(w);
            glib::spawn_future_local(async move { w.undo().await });
        });
        action("copy", |w| {
            let files = w.view().selected_files();
            if !files.is_empty() {
                clipboard::set(&w.window.clipboard(), &files, false);
            }
        });
        action("cut", |w| {
            let files = w.view().selected_files();
            if !files.is_empty() && !files.iter().any(places::in_trash) {
                clipboard::set(&w.window.clipboard(), &files, true);
            }
        });
        action("duplicate", |w| {
            let files = w.view().selected_files();
            if !files.is_empty() && w.can_write.get() && !files.iter().any(places::in_trash) {
                w.run(Job::Duplicate(files), true, |window, outcome| {
                    window.select_created(&outcome)
                });
            }
        });
        action("trash", |w| {
            let files = w.view().selected_files();
            w.trash_files(files);
        });
        action("delete", |w| {
            let files = w.view().selected_files();
            w.delete_files(files);
        });
        action("restore", |w| {
            let files: Vec<gio::File> = w
                .view()
                .selected_files()
                .into_iter()
                .filter(places::in_trash)
                .collect();
            if !files.is_empty() {
                w.run(Job::Restore(files), true, |_, _| {});
            }
        });
        action("empty-trash", |w| w.empty_trash());
        action("compress", |w| {
            let files = w.view().selected_files();
            if let Some(folder) = files.first().and_then(|file| file.parent())
                && files.iter().all(|file| file.path().is_some())
            {
                w.run(Job::Compress { files, folder }, true, |window, outcome| {
                    window.select_created(&outcome);
                });
            }
        });
        action("extract", |w| {
            let archives = w.view().selected_files();
            w.extract(archives);
        });
        action("properties", |w| {
            let infos = w.view().selected();
            if !infos.is_empty() {
                properties::show(&w.window, &infos);
                return;
            }
            let Some(folder) = w.location().folder().cloned() else {
                return;
            };
            let w = Rc::clone(w);
            glib::spawn_future_local(async move {
                if let Ok(info) = folder
                    .query_info_future(
                        files::ATTRIBUTES,
                        gio::FileQueryInfoFlags::NONE,
                        glib::Priority::DEFAULT,
                    )
                    .await
                {
                    info.set_attribute_object("standard::file", &folder);
                    properties::show(&w.window, &[info]);
                }
            });
        });
        action("select-all", |w| match w.location() {
            Location::Folder(_) => w.view().select_all(),
            Location::Applications => {}
        });
        action("add-bookmark", |w| {
            if let [file] = w.view().selected_files().as_slice() {
                sidebar::add_bookmark(file);
            }
        });
        action("add-folder-bookmark", |w| {
            if let Some(folder) = w.location().folder() {
                sidebar::add_bookmark(folder);
            }
        });
        with_string("remove-bookmark", |_, uri| {
            sidebar::remove_bookmark(&gio::File::for_uri(uri))
        });
        with_string("launch-app", |w, id| {
            if let Some(app) = gio::AppInfo::all()
                .into_iter()
                .find(|app| app.id().as_deref() == Some(id))
            {
                w.launch_app(&app);
            }
        });
        with_string("pin-start", |_, id| crate::apps::toggle_pin(true, id));
        with_string("pin-taskbar", |_, id| crate::apps::toggle_pin(false, id));

        for key in ["show-hidden", "view", "sort-by", "sort-descending"] {
            self.window.add_action(&self.settings.create_action(key));
        }
    }
}

/// What a new item is made from.
enum NewItem {
    Folder,
    TextFile,
    Template(gio::File),
}

/// The user's terminal app.
fn terminal() -> Option<gio::AppInfo> {
    gio::AppInfo::all().into_iter().find(|app| {
        app.should_show()
            && app
                .downcast_ref::<gio_unix::DesktopAppInfo>()
                .and_then(|app| app.categories())
                .is_some_and(|categories| categories.split(';').any(|c| c == "TerminalEmulator"))
    })
}

/// New documents from the files in the user's Templates folder, its folders as submenus.
fn templates_menu() -> Option<gio::Menu> {
    let folder = glib::user_special_dir(glib::UserDirectory::Templates)
        .filter(|folder| *folder != glib::home_dir())?;
    fn folder_menu(folder: &std::path::Path) -> Option<gio::Menu> {
        let mut entries: Vec<_> = std::fs::read_dir(folder)
            .ok()?
            .flatten()
            .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
            .collect();
        entries.sort_by_key(|entry| {
            glib::FilenameCollationKey::from(entry.file_name().to_string_lossy())
        });
        let menu = gio::Menu::new();
        for entry in entries {
            let path = entry.path();
            let name = glib::filename_display_name(entry.file_name());
            if path.is_dir() {
                if let Some(submenu) = folder_menu(&path) {
                    menu.append_submenu(Some(&name), &submenu);
                }
                continue;
            }
            let label = files::split_name(&name).0.to_owned();
            let item = gio::MenuItem::new(Some(&label), None);
            let uri = gio::File::for_path(&path).uri();
            item.set_action_and_target_value(
                Some("win.new-from-template"),
                Some(&uri.to_variant()),
            );
            menu.append_item(&item);
        }
        (menu.n_items() > 0).then_some(menu)
    }
    folder_menu(&folder)
}

fn count(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn icon_button(icon: &str, action: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .action_name(action)
        .build()
}

fn menu_item(label: &str, action: &str, keys: Option<&str>) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), Some(action));
    if let Some(keys) = keys {
        item.set_attribute_value("accel", Some(&keys.to_variant()));
    }
    item
}

/// Showing hidden files and the sort order.
fn view_options() -> gio::Menu {
    let options = gio::Menu::new();
    options.append_item(&menu_item(
        "Show Hidden Files",
        "win.show-hidden",
        Some("<Control>h"),
    ));
    let sort = gio::Menu::new();
    let by = gio::Menu::new();
    for order in files::SortBy::ALL {
        let item = gio::MenuItem::new(Some(order.label()), None);
        item.set_action_and_target_value(Some("win.sort-by"), Some(&order.id().to_variant()));
        by.append_item(&item);
    }
    sort.append_section(None, &by);
    let direction = gio::Menu::new();
    direction.append(Some("Reversed"), Some("win.sort-descending"));
    sort.append_section(None, &direction);
    options.append_submenu(Some("Sort By"), &sort);
    options
}

fn main_menu() -> gtk::MenuButton {
    let menu = gio::Menu::new();
    let windows = gio::Menu::new();
    windows.append_item(&menu_item("New Tab", "win.new-tab", Some("<Control>t")));
    windows.append_item(&menu_item(
        "New Window",
        "app.new-window",
        Some("<Control>n"),
    ));
    menu.append_section(None, &windows);
    menu.append_section(None, &view_options());
    let zoom = gio::Menu::new();
    zoom.append_item(&menu_item("Zoom In", "win.zoom-in", Some("<Control>plus")));
    zoom.append_item(&menu_item(
        "Zoom Out",
        "win.zoom-out",
        Some("<Control>minus"),
    ));
    zoom.append_item(&menu_item(
        "Reset Size",
        "win.zoom-reset",
        Some("<Control>0"),
    ));
    menu.append_section(None, &zoom);
    gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .build()
}

/// The progress of all operations as one pie; an arc goes round while it is unknown.
fn draw_pie(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, width: i32, height: i32) {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let tasks = ops::tasks().shown();
    let known: Vec<f64> = tasks
        .iter()
        .filter_map(|task| task.fraction.get())
        .collect();
    let color = area.color();
    let paint = |alpha: f64| {
        cr.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            alpha,
        );
    };
    let (cx, cy) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let radius = cx.min(cy) - 1.0;
    paint(0.25);
    cr.arc(cx, cy, radius, 0.0, TAU);
    let _ = cr.fill();
    paint(1.0);
    if known.is_empty() {
        let turn = (glib::monotonic_time() as f64 / 1_000_000.0).fract() * TAU;
        cr.set_line_width(2.0);
        cr.arc(cx, cy, radius - 1.0, turn, turn + FRAC_PI_2);
        let _ = cr.stroke();
        return;
    }
    let fraction = known.iter().sum::<f64>() / known.len() as f64;
    cr.move_to(cx, cy);
    cr.arc(cx, cy, radius, -FRAC_PI_2, -FRAC_PI_2 + fraction * TAU);
    cr.close_path();
    let _ = cr.fill();
}
