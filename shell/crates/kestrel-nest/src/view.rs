//! The items of a folder or a search, as a grid of icons or a list with details. Items
//! open with a double click or Enter, drag to other folders and apps, and take files
//! dropped on them; right-click shows what can be done with them.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use crate::files::{self, SortBy};
use crate::folder::FolderList;
use crate::search::Search;
use crate::thumbs::Need;
use crate::window::Window;

/// The icon sizes zooming steps through.
const GRID_SIZES: [i32; 4] = [48, 64, 96, 128];
const LIST_SIZES: [i32; 3] = [16, 24, 32];
/// The most columns the grid lays out. It keeps thirty rows of them as widgets at all
/// times, so a wider limit costs memory and time in every large folder.
const GRID_COLUMNS: u32 = 16;
/// A folder still loading after this long shows a spinner.
const SLOW: Duration = Duration::from_millis(400);

pub struct View {
    /// The window showing the view: another one after its tab is dragged there.
    window: RefCell<Weak<Window>>,
    settings: gio::Settings,
    pub widget: gtk::Overlay,
    pages: gtk::Stack,
    directory: Rc<FolderList>,
    filter: gtk::CustomFilter,
    filtered: gtk::FilterListModel,
    search: Search,
    searching: Cell<bool>,
    sorter: gtk::CustomSorter,
    sorted: gtk::SortListModel,
    pub selection: gtk::MultiSelection,
    grid: gtk::GridView,
    list: gtk::ColumnView,
    columns: Vec<(SortBy, gtk::ColumnViewColumn)>,
    location_column: gtk::ColumnViewColumn,
    error: adw::StatusPage,
    /// Says that nothing is here, over a grid or list without items. Clicks go through
    /// it, so an empty folder still takes a right click and dropped files.
    empty: adw::StatusPage,
    sort: Rc<Cell<(SortBy, bool)>>,
    show_hidden: Rc<Cell<bool>>,
    grid_mode: Cell<bool>,
    slow: Cell<bool>,
    /// Files to select once they show up, such as a new folder or pasted files.
    pending: RefCell<Vec<gio::File>>,
    /// The files selected. A folder replaces an item when its file changes, which would
    /// drop it from the selection; these get selected again.
    kept: RefCell<HashSet<String>>,
    keeping: Cell<bool>,
    /// Whether the next files found replace the selection, rather than join it.
    fresh_selection: Cell<bool>,
    /// Files being dragged out of this view: they cannot be dropped on themselves.
    dragged: RefCell<Vec<gio::File>>,
    syncing_columns: Cell<bool>,
}

impl View {
    pub fn new(window: Weak<Window>, settings: &gio::Settings) -> Rc<Self> {
        let directory = FolderList::new(files::ATTRIBUTES);
        let show_hidden = Rc::new(Cell::new(settings.boolean("show-hidden")));
        let filter = gtk::CustomFilter::new(glib::clone!(
            #[strong]
            show_hidden,
            move |item| {
                show_hidden.get()
                    || item
                        .downcast_ref::<gio::FileInfo>()
                        .is_some_and(|info| !files::is_hidden(info))
            }
        ));
        let filtered =
            gtk::FilterListModel::new(Some(directory.items.clone()), Some(filter.clone()));
        let sort = Rc::new(Cell::new((
            SortBy::from_id(&settings.string("sort-by")),
            settings.boolean("sort-descending"),
        )));
        let sorter = gtk::CustomSorter::new(glib::clone!(
            #[strong]
            sort,
            move |a, b| {
                let (by, descending) = sort.get();
                match (
                    a.downcast_ref::<gio::FileInfo>(),
                    b.downcast_ref::<gio::FileInfo>(),
                ) {
                    (Some(a), Some(b)) => files::compare(a, b, by, descending).into(),
                    _ => gtk::Ordering::Equal,
                }
            }
        ));
        let sorted = gtk::SortListModel::new(Some(filtered.clone()), Some(sorter.clone()));
        let selection = gtk::MultiSelection::new(Some(sorted.clone()));

        Rc::new_cyclic(|this: &Weak<Self>| {
            let grid = gtk::GridView::builder()
                .model(&selection)
                .factory(&grid_factory(this.clone(), settings.int("grid-icon-size")))
                .enable_rubberband(true)
                .max_columns(GRID_COLUMNS)
                .build();
            grid.add_css_class("nest-grid");
            let list = gtk::ColumnView::builder()
                .model(&selection)
                .enable_rubberband(true)
                .reorderable(false)
                .build();
            list.add_css_class("nest-list");
            let mut columns = Vec::new();
            for by in SortBy::ALL {
                let column = gtk::ColumnViewColumn::builder()
                    .title(by.label())
                    .factory(&list_factory(
                        this.clone(),
                        Some(by),
                        settings.int("list-icon-size"),
                    ))
                    .sorter(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal))
                    .resizable(true)
                    .expand(by == SortBy::Name)
                    .build();
                if by == SortBy::Name {
                    column.set_fixed_width(-1);
                } else {
                    column.set_fixed_width(match by {
                        SortBy::Size => 100,
                        _ => 170,
                    });
                }
                list.append_column(&column);
                columns.push((by, column));
            }
            let location_column = gtk::ColumnViewColumn::builder()
                .title("Location")
                .factory(&list_factory(this.clone(), None, 0))
                .resizable(true)
                .fixed_width(200)
                .visible(false)
                .build();
            list.insert_column(1, &location_column);

            let error = adw::StatusPage::builder()
                .icon_name("folder-symbolic")
                .build();
            error.add_css_class("compact");
            let spinner = adw::Spinner::builder()
                .width_request(32)
                .height_request(32)
                .halign(gtk::Align::Center)
                .valign(gtk::Align::Center)
                .build();

            let pages = gtk::Stack::new();
            pages.add_named(&scrolled(&grid), Some("grid"));
            pages.add_named(&scrolled(&list), Some("list"));
            pages.add_named(&error, Some("error"));
            pages.add_named(&spinner, Some("loading"));

            let empty = adw::StatusPage::builder()
                .can_target(false)
                .visible(false)
                .build();
            empty.add_css_class("compact");
            empty.add_css_class("dim-label");
            let widget = gtk::Overlay::builder().child(&pages).build();
            widget.add_overlay(&empty);

            Self {
                window: RefCell::new(window),
                settings: settings.clone(),
                widget,
                pages,
                directory,
                filter,
                filtered,
                search: Search::new(),
                searching: Cell::new(false),
                sorter,
                sorted,
                selection,
                grid,
                list,
                columns,
                location_column,
                error,
                empty,
                sort,
                show_hidden,
                grid_mode: Cell::new(settings.string("view") != "list"),
                slow: Cell::new(false),
                pending: RefCell::default(),
                kept: RefCell::default(),
                keeping: Cell::new(false),
                fresh_selection: Cell::new(false),
                dragged: RefCell::default(),
                syncing_columns: Cell::new(false),
            }
        })
    }

    fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().upgrade()
    }

    /// Moves the view to another window, with its tab.
    pub fn set_window(&self, window: Weak<Window>) {
        self.window.replace(window);
    }

    /// Hooks the view up once it has its place in the window.
    pub fn connect(self: &Rc<Self>, settings: &gio::Settings) {
        let weak = Rc::downgrade(self);
        settings.connect_changed(None, move |settings, key| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            match key {
                "show-hidden" => {
                    view.show_hidden.set(settings.boolean(key));
                    view.filter.changed(gtk::FilterChange::Different);
                    view.restart_search();
                }
                "sort-by" | "sort-descending" => {
                    view.sort.set((
                        SortBy::from_id(&settings.string("sort-by")),
                        settings.boolean("sort-descending"),
                    ));
                    view.sorter.changed(gtk::SorterChange::Different);
                    view.sync_columns();
                }
                "view" => {
                    view.grid_mode.set(settings.string(key) != "list");
                    view.update_page();
                }
                "grid-icon-size" => view
                    .grid
                    .set_factory(Some(&grid_factory(weak.clone(), settings.int(key)))),
                "list-icon-size" => {
                    if let Some((by, column)) =
                        view.columns.iter().find(|(by, _)| *by == SortBy::Name)
                    {
                        column.set_factory(Some(&list_factory(
                            weak.clone(),
                            Some(*by),
                            settings.int(key),
                        )));
                    }
                }
                _ => {}
            }
        });
        self.sync_columns();
        if let Some(sorter) = self.list.sorter() {
            let weak = Rc::downgrade(self);
            let settings = settings.clone();
            sorter.connect_changed(move |sorter, _| {
                let Some(view) = weak.upgrade() else {
                    return;
                };
                let Some(sorter) = sorter.downcast_ref::<gtk::ColumnViewSorter>() else {
                    return;
                };
                if view.syncing_columns.get() {
                    return;
                }
                let column = sorter.primary_sort_column();
                let Some((by, _)) = view
                    .columns
                    .iter()
                    .find(|(_, c)| Some(c) == column.as_ref())
                else {
                    return;
                };
                let descending = sorter.primary_sort_order() == gtk::SortType::Descending;
                let _ = settings.set_string("sort-by", by.id());
                let _ = settings.set_boolean("sort-descending", descending);
            });
        }

        let weak = Rc::downgrade(self);
        self.directory.connect_loading(move || {
            if let Some(view) = weak.upgrade() {
                view.show_loaded();
                view.update_page();
                if let Some(window) = view.window() {
                    window.update_status();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_done(move || {
            if let Some(view) = weak.upgrade() {
                view.update_page();
            }
        });
        let weak = Rc::downgrade(self);
        self.directory.connect_error(move || {
            if let Some(view) = weak.upgrade()
                && let Some(error) = view.directory.error()
            {
                view.failed(&error);
            }
        });
        let weak = Rc::downgrade(self);
        self.sorted
            .connect_items_changed(move |_, _, removed, added| {
                if let Some(view) = weak.upgrade() {
                    // Once the selection has taken in the change too.
                    let pending = Rc::downgrade(&view);
                    let updated = removed > 0 && added > 0;
                    glib::idle_add_local_once(move || {
                        if let Some(view) = pending.upgrade() {
                            if updated {
                                view.keep_selection();
                            }
                            view.select_pending();
                        }
                    });
                    view.update_page();
                    if let Some(window) = view.window() {
                        window.update_status();
                    }
                }
            });
        let weak = Rc::downgrade(self);
        self.selection.connect_selection_changed(move |_, _, _| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            if !view.keeping.get() {
                let selected = view
                    .selected_files()
                    .iter()
                    .map(|file| file.uri().into())
                    .collect();
                view.kept.replace(selected);
            }
            if let Some(window) = view.window() {
                window.selection_changed();
            }
        });
        for activatable in [
            self.grid.upcast_ref::<gtk::Widget>(),
            self.list.upcast_ref(),
        ] {
            self.connect_background(activatable);
            drag_items_not_rubberband(activatable);
            self.zoom_with_wheel(activatable);
        }
        let weak = Rc::downgrade(self);
        self.grid.connect_activate(move |_, position| {
            if let Some(view) = weak.upgrade() {
                view.activate(position);
            }
        });
        let weak = Rc::downgrade(self);
        self.list.connect_activate(move |_, position| {
            if let Some(view) = weak.upgrade() {
                view.activate(position);
            }
        });
        self.widget.add_controller(self.drop_target(None));
        self.update_page();
    }

    /// Clicks on empty space: a click clears the selection, right-click shows what can be
    /// done in the folder.
    fn connect_background(self: &Rc<Self>, widget: &gtk::Widget) {
        let click = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(view) = weak.upgrade() else {
                return;
            };
            let Some(widget) = gesture.widget() else {
                return;
            };
            if on_item(&widget, x, y) {
                return;
            }
            match gesture.current_button() {
                gdk::BUTTON_SECONDARY => {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    view.selection.unselect_all();
                    if let Some(window) = view.window()
                        && let Some(menu) = window.background_menu()
                        && let Some(point) = widget
                            .compute_point(&view.widget, &graphene::Point::new(x as f32, y as f32))
                    {
                        view.popup(&menu, f64::from(point.x()), f64::from(point.y()));
                    }
                }
                gdk::BUTTON_PRIMARY => {
                    view.focus();
                    let modifiers = gesture.current_event_state();
                    if !modifiers
                        .intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
                    {
                        view.selection.unselect_all();
                    }
                }
                _ => {}
            }
        });
        widget.add_controller(click);
    }

    /// Makes the icons bigger (`step` 1), smaller (-1) or as they were at first (0).
    pub fn zoom(&self, step: i32) {
        let (key, sizes) = if self.grid_mode.get() {
            ("grid-icon-size", &GRID_SIZES[..])
        } else {
            ("list-icon-size", &LIST_SIZES[..])
        };
        let nearest = |size: i32| {
            (0..sizes.len())
                .min_by_key(|&i| (sizes[i] - size).abs())
                .unwrap_or(0)
        };
        let index = if step == 0 {
            let default = self
                .settings
                .default_value(key)
                .and_then(|value| value.get::<i32>())
                .unwrap_or(sizes[0]);
            nearest(default)
        } else {
            (nearest(self.settings.int(key)) as i32 + step).clamp(0, sizes.len() as i32 - 1)
                as usize
        };
        let _ = self.settings.set_int(key, sizes[index]);
    }

    /// Ctrl with the mouse wheel zooms, as in a browser.
    fn zoom_with_wheel(self: &Rc<Self>, items: &gtk::Widget) {
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = Rc::downgrade(self);
        // A touchpad scrolls in small amounts: a step takes a whole notch.
        let moved = Cell::new(0.0);
        scroll.connect_scroll(move |scroll, _, dy| {
            if !scroll
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK)
            {
                moved.set(0.0);
                return glib::Propagation::Proceed;
            }
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            moved.set(moved.get() + dy);
            if moved.get().abs() >= 1.0 {
                view.zoom(if moved.get() < 0.0 { 1 } else { -1 });
                moved.set(0.0);
            }
            glib::Propagation::Stop
        });
        items.add_controller(scroll);
    }

    pub fn show(self: &Rc<Self>, folder: &gio::File) {
        self.search.stop();
        self.searching.set(false);
        self.location_column.set_visible(false);
        self.sorted.set_model(None::<&gio::ListModel>);
        self.dragged.borrow_mut().clear();
        self.directory.set_file(folder);
        self.show_loaded();
        self.slow.set(false);
        let weak = Rc::downgrade(self);
        let shown = folder.clone();
        glib::timeout_add_local_once(SLOW, move || {
            if let Some(view) = weak.upgrade()
                && view.is_loading()
                && view.folder().is_some_and(|folder| folder.equal(&shown))
            {
                view.slow.set(true);
                view.update_page();
            }
        });
        self.update_page();
    }

    /// Shows the folder's items once all of them are read. Taking them in as they come
    /// would sort, lay out and draw a large folder again with every lot.
    fn show_loaded(&self) {
        if !self.searching.get() && !self.directory.is_loading() {
            self.sorted.set_model(Some(&self.filtered));
        }
    }

    /// Searches the folder shown and everything in it; an empty query shows the folder.
    pub fn search(self: &Rc<Self>, query: &str) {
        let query = query.trim();
        let Some(root) = self.directory.file() else {
            return;
        };
        if query.is_empty() {
            if self.searching.get() {
                self.show(&root);
            }
            return;
        }
        self.searching.set(true);
        self.location_column.set_visible(true);
        self.sorted.set_model(Some(&self.search.results));
        self.search.start(&root, query, self.show_hidden.get());
        self.update_page();
    }

    /// Searches again, after the files or what shows of them changed.
    pub fn restart_search(self: &Rc<Self>) {
        if self.searching.get()
            && let Some(window) = self.window()
        {
            // The results go and come back: the keyboard stays with them.
            let focused = self.widget.focus_child().is_some();
            self.search(&window.search_text());
            if focused {
                self.focus();
            }
        }
    }

    pub fn is_searching(&self) -> bool {
        self.searching.get()
    }

    pub fn folder(&self) -> Option<gio::File> {
        self.directory.file()
    }

    pub fn is_loading(&self) -> bool {
        !self.searching.get() && self.directory.is_loading()
    }

    fn failed(&self, error: &glib::Error) {
        if error.matches(gio::IOErrorEnum::NotMounted)
            && let (Some(window), Some(folder)) = (self.window(), self.directory.file())
        {
            window.mount(&folder);
            return;
        }
        let title = self
            .directory
            .file()
            .map(|folder| format!("Can't Open “{}”", crate::places::name(&folder)))
            .unwrap_or_default();
        self.error.set_title(&title);
        self.error
            .set_description(Some(&glib::markup_escape_text(error.message())));
        self.update_page();
    }

    fn update_page(&self) {
        let page = if !self.searching.get() && self.directory.error().is_some() {
            "error"
        } else if self.is_loading() && self.slow.get() && self.sorted.n_items() == 0 {
            "loading"
        } else if self.grid_mode.get() {
            "grid"
        } else {
            "list"
        };
        self.pages.set_visible_child_name(page);

        let searching = self.searching.get();
        let waiting = if searching {
            self.search.is_running()
        } else {
            self.directory.is_loading()
        };
        let empty = matches!(page, "grid" | "list") && !waiting && self.sorted.n_items() == 0;
        if empty {
            let in_trash = self
                .directory
                .file()
                .is_some_and(|folder| folder.has_uri_scheme("trash"));
            let (icon, title) = match (searching, in_trash) {
                (true, _) => ("edit-find-symbolic", "No Results"),
                (false, true) => ("user-trash-symbolic", "Trash is Empty"),
                (false, false) => ("folder-symbolic", "Folder is Empty"),
            };
            self.empty.set_icon_name(Some(icon));
            self.empty.set_title(title);
        }
        self.empty.set_visible(empty);
    }

    fn sync_columns(&self) {
        let (by, descending) = self.sort.get();
        let column = self.columns.iter().find(|(b, _)| *b == by).map(|(_, c)| c);
        self.syncing_columns.set(true);
        let order = if descending {
            gtk::SortType::Descending
        } else {
            gtk::SortType::Ascending
        };
        self.list.sort_by_column(column, order);
        self.syncing_columns.set(false);
    }

    /// How many items show.
    pub fn count(&self) -> u32 {
        self.sorted.n_items()
    }

    fn info_at(&self, position: u32) -> Option<gio::FileInfo> {
        self.sorted.item(position).and_downcast()
    }

    /// The selected items, in the order shown.
    pub fn selected(&self) -> Vec<gio::FileInfo> {
        let set = self.selection.selection();
        (0..set.size())
            .filter_map(|i| self.info_at(set.nth(i as u32)))
            .collect()
    }

    pub fn selected_files(&self) -> Vec<gio::File> {
        self.selected().iter().filter_map(files::file).collect()
    }

    pub fn select_all(&self) {
        self.selection.select_all();
    }

    /// Selects these files as soon as they show.
    pub fn select_files(&self, files: Vec<gio::File>) {
        self.pending.replace(files);
        self.fresh_selection.set(true);
        self.select_pending();
    }

    /// Selects again the selected files the folder replaced with fresh items.
    fn keep_selection(&self) {
        let kept = self.kept.borrow().clone();
        if kept.is_empty() {
            return;
        }
        self.keeping.set(true);
        for position in 0..self.sorted.n_items() {
            if !self.selection.is_selected(position)
                && let Some(file) = self.info_at(position).as_ref().and_then(files::file)
                && kept.contains(file.uri().as_str())
            {
                self.selection.select_item(position, false);
            }
        }
        self.keeping.set(false);
    }

    fn select_pending(&self) {
        if self.pending.borrow().is_empty() {
            return;
        }
        let mut found = Vec::new();
        {
            let mut pending = self.pending.borrow_mut();
            for position in 0..self.sorted.n_items() {
                let Some(file) = self.info_at(position).as_ref().and_then(files::file) else {
                    continue;
                };
                if let Some(index) = pending.iter().position(|p| p.equal(&file)) {
                    pending.remove(index);
                    found.push(position);
                }
            }
        }
        let Some(&first) = found.first() else {
            return;
        };
        if self.fresh_selection.replace(false) {
            let selected = gtk::Bitset::new_empty();
            for position in &found {
                selected.add(*position);
            }
            let all = gtk::Bitset::new_range(0, self.sorted.n_items());
            self.selection.set_selection(&selected, &all);
        } else {
            for position in &found {
                self.selection.select_item(*position, false);
            }
        }
        self.scroll_to(first);
    }

    fn scroll_to(&self, position: u32) {
        if self.grid_mode.get() {
            self.grid
                .scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
        } else {
            self.list
                .scroll_to(position, None, gtk::ListScrollFlags::FOCUS, None);
        }
    }

    /// Gives the items the keyboard, even before the window shows.
    pub fn focus(&self) {
        let items: gtk::Widget = if self.grid_mode.get() {
            self.grid.clone().upcast()
        } else {
            self.list.clone().upcast()
        };
        if let Some(root) = items.root() {
            root.set_focus(Some(&items));
        }
    }

    fn activate(&self, position: u32) {
        let Some(window) = self.window() else {
            return;
        };
        let items = if self.selection.is_selected(position) {
            self.selected()
        } else {
            self.info_at(position).into_iter().collect()
        };
        window.open(&items, false);
    }

    /// Right-click on an item: selects it unless it is part of the selection, then shows
    /// what can be done with the selection.
    fn item_menu(&self, position: u32, widget: &gtk::Widget, x: f64, y: f64) {
        if !self.selection.is_selected(position) {
            self.selection.select_item(position, true);
        }
        let Some(window) = self.window() else {
            return;
        };
        let Some(menu) = window.item_menu() else {
            return;
        };
        if let Some(point) =
            widget.compute_point(&self.widget, &graphene::Point::new(x as f32, y as f32))
        {
            self.popup(&menu, f64::from(point.x()), f64::from(point.y()));
        }
    }

    fn popup(&self, model: &gio::Menu, x: f64, y: f64) {
        popup_menu(&self.widget, model, x, y);
    }

    pub fn close(&self) {
        self.search.stop();
        self.directory.stop();
    }

    /// Makes a cell an item: right-click, dragging out and, for folders, dropping in.
    fn attach(self: &Rc<Self>, widget: &gtk::Widget, cell: &glib::Object, icon: &gtk::Image) {
        widget.add_css_class("nest-item");
        let cell = cell.downgrade();

        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let weak = Rc::downgrade(self);
        let cell_for_click = cell.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let (Some(view), Some(cell), Some(widget)) =
                (weak.upgrade(), cell_for_click.upgrade(), gesture.widget())
            {
                view.item_menu(position(&cell), &widget, x, y);
            }
        });
        widget.add_controller(click);

        // The middle button opens a folder in a tab of its own, behind this one.
        let middle = gtk::GestureClick::builder()
            .button(gdk::BUTTON_MIDDLE)
            .build();
        let weak = Rc::downgrade(self);
        let cell_for_middle = cell.clone();
        middle.connect_pressed(move |gesture, _, _, _| {
            let Some(info) = cell_for_middle.upgrade().as_ref().and_then(item) else {
                return;
            };
            if files::is_folder(&info)
                && let Some(folder) = files::target(&info)
                && let Some(window) = weak.upgrade().and_then(|view| view.window())
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                window.open_tabs(&[folder], false);
            }
        });
        widget.add_controller(middle);

        let drag = gtk::DragSource::builder()
            .actions(gdk::DragAction::COPY | gdk::DragAction::MOVE)
            .build();
        let weak = Rc::downgrade(self);
        let cell_for_drag = cell.clone();
        drag.connect_prepare(move |_, _, _| {
            let view = weak.upgrade()?;
            let position = position(&cell_for_drag.upgrade()?);
            if !view.selection.is_selected(position) {
                view.selection.select_item(position, true);
            }
            let files = view.selected_files();
            if files.is_empty() {
                return None;
            }
            view.dragged.replace(files.clone());
            Some(gdk::ContentProvider::for_value(
                &gdk::FileList::from_array(&files).to_value(),
            ))
        });
        let icon = icon.downgrade();
        drag.connect_drag_begin(move |source, _| {
            if let Some(icon) = icon.upgrade() {
                let paintable = gtk::WidgetPaintable::new(Some(&icon));
                source.set_icon(Some(&paintable), icon.width() / 2, icon.height() / 2);
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            if let Some(view) = weak.upgrade() {
                view.dragged.borrow_mut().clear();
            }
        });
        widget.add_controller(drag);

        widget.add_controller(self.drop_target(Some(cell)));
    }

    /// Takes files dropped on a folder item, or on the view for the folder it shows.
    fn drop_target(self: &Rc<Self>, cell: Option<glib::WeakRef<glib::Object>>) -> gtk::DropTarget {
        let target = gtk::DropTarget::new(
            gdk::FileList::static_type(),
            gdk::DragAction::COPY | gdk::DragAction::MOVE,
        );
        target.set_preload(true);
        let destination = {
            let weak = Rc::downgrade(self);
            move || -> Option<gio::File> {
                let view = weak.upgrade()?;
                match &cell {
                    Some(cell) => {
                        let info = item(&cell.upgrade()?)?;
                        let file = files::target(&info)?;
                        let dragged = view.dragged.borrow();
                        (files::is_folder(&info) && !dragged.iter().any(|d| d.equal(&file)))
                            .then_some(file)
                    }
                    None if view.searching.get() => None,
                    None => view.directory.file(),
                }
            }
        };
        let destination = Rc::new(destination);
        target.connect_accept(glib::clone!(
            #[strong]
            destination,
            move |_, drop| {
                drop.formats().contains_type(gdk::FileList::static_type())
                    && destination().is_some()
            }
        ));
        let weak = Rc::downgrade(self);
        let choose = glib::clone!(
            #[strong]
            destination,
            move |target: &gtk::DropTarget| -> gdk::DragAction {
                let (Some(view), Some(destination)) = (weak.upgrade(), destination()) else {
                    return gdk::DragAction::empty();
                };
                let dropped = dropped_files(target);
                // Already here: nothing to do.
                let here = !dropped.is_empty()
                    && dropped.iter().all(|file| {
                        file.parent()
                            .is_some_and(|parent| parent.equal(&destination))
                    });
                if here && !view.searching.get() {
                    return gdk::DragAction::empty();
                }
                drop_action(target, &dropped, &destination)
            }
        );
        let choose = Rc::new(choose);
        target.connect_enter(glib::clone!(
            #[strong]
            choose,
            move |target, _, _| {
                if let Some(widget) = target.widget() {
                    widget.add_css_class("drop-target");
                }
                choose(target)
            }
        ));
        target.connect_motion(glib::clone!(
            #[strong]
            choose,
            move |target, _, _| choose(target)
        ));
        target.connect_leave(|target| {
            if let Some(widget) = target.widget() {
                widget.remove_css_class("drop-target");
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |target, value, _, _| {
            if let Some(widget) = target.widget() {
                widget.remove_css_class("drop-target");
            }
            let action = choose(target);
            let (Some(view), Some(destination), Ok(list)) =
                (weak.upgrade(), destination(), value.get::<gdk::FileList>())
            else {
                return false;
            };
            if action.is_empty() {
                return false;
            }
            if let Some(window) = view.window() {
                window.transfer(list.files(), &destination, action == gdk::DragAction::MOVE);
            }
            true
        });
        target
    }

    /// Shows a preview or icon for an item in an image.
    fn set_icon(image: &gtk::Image, cell: &glib::Object, info: &gio::FileInfo) {
        let weak_cell = cell.downgrade();
        let weak_image = image.downgrade();
        let shown = info.clone();
        // The image, while its cell still shows this item.
        let target = Rc::new(move || {
            let (cell, image) = (weak_cell.upgrade()?, weak_image.upgrade()?);
            (item(&cell).as_ref() == Some(&shown)).then_some(image)
        });
        let need = glib::clone!(
            #[strong]
            target,
            move || match target() {
                Some(image) if in_sight(&image) => Need::Now,
                Some(_) => Need::Soon,
                None => Need::Gone,
            }
        );
        let ready = move |texture: gdk::Texture| {
            if let Some(image) = target() {
                image.set_paintable(Some(&texture));
            }
        };
        let size = image.pixel_size() * image.scale_factor();
        match crate::thumbs::preview(info, size, need, ready) {
            Some(texture) => image.set_paintable(Some(&texture)),
            None => image.set_from_gicon(
                &info
                    .icon()
                    .unwrap_or_else(|| gio::ThemedIcon::new("text-x-generic").upcast()),
            ),
        }
    }
}

/// Opens a context menu at a point of `parent`: downward, or upward in the lower half so
/// it stays on screen. Each menu is made for the moment and goes once closed.
pub fn popup_menu(parent: &impl IsA<gtk::Widget>, model: &gio::Menu, x: f64, y: f64) {
    let menu = gtk::PopoverMenu::from_model(None::<&gio::MenuModel>);
    menu.set_has_arrow(false);
    menu.set_halign(gtk::Align::Start);
    let upward = y > f64::from(parent.height()) / 2.0;
    menu.set_position(if upward {
        gtk::PositionType::Top
    } else {
        gtk::PositionType::Bottom
    });
    menu.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    // Parented first, so the items find their actions before the menu takes its size.
    menu.set_parent(parent);
    menu.set_menu_model(Some(model));
    // After the chosen item has run.
    menu.connect_closed(|menu| {
        let menu = menu.clone();
        glib::idle_add_local_once(move || menu.unparent());
    });
    glib::idle_add_local_once(move || menu.popup());
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build()
}

/// Whether a widget of a scrolling view is in the part that shows.
fn in_sight(widget: &gtk::Image) -> bool {
    let Some(scroller) = widget.ancestor(gtk::ScrolledWindow::static_type()) else {
        return false;
    };
    widget.is_mapped()
        && widget.compute_bounds(&scroller).is_some_and(|bounds| {
            bounds.y() < scroller.height() as f32 && bounds.y() + bounds.height() > 0.0
        })
}

/// Whether a point of a grid or list is on an item: grid items are "child" widgets and
/// list rows are "row" widgets.
fn on_item(items: &gtk::Widget, x: f64, y: f64) -> bool {
    let mut picked = items.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(current) = picked.filter(|current| current != items) {
        if matches!(current.css_name().as_str(), "child" | "row") {
            return true;
        }
        picked = current.parent();
    }
    false
}

/// A press on an item drags it, as in Finder; only a press on empty space draws a
/// selection rectangle. GTK would start the rectangle on a quick drag from an item too.
fn drag_items_not_rubberband(items: &gtk::Widget) {
    let press = gtk::GestureClick::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    let rubberband = |items: &gtk::Widget, on: bool| {
        if let Some(grid) = items.downcast_ref::<gtk::GridView>() {
            grid.set_enable_rubberband(on);
        } else if let Some(list) = items.downcast_ref::<gtk::ColumnView>() {
            list.set_enable_rubberband(on);
        }
    };
    press.connect_pressed(move |gesture, _, x, y| {
        if let Some(items) = gesture.widget() {
            rubberband(&items, !on_item(&items, x, y));
        }
    });
    press.connect_end(move |gesture, _| {
        if let Some(items) = gesture.widget() {
            rubberband(&items, true);
        }
    });
    items.add_controller(press);
}

/// The item a list item or column view cell shows.
fn item(cell: &glib::Object) -> Option<gio::FileInfo> {
    cell.property::<Option<glib::Object>>("item").and_downcast()
}

fn position(cell: &glib::Object) -> u32 {
    cell.property("position")
}

fn dropped_files(target: &gtk::DropTarget) -> Vec<gio::File> {
    target
        .value()
        .and_then(|value| value.get::<gdk::FileList>().ok())
        .map(|list| list.files())
        .unwrap_or_default()
}

/// Moves within a drive and copies across drives, as Finder does; Ctrl copies and Shift
/// moves.
fn drop_action(
    target: &gtk::DropTarget,
    dropped: &[gio::File],
    destination: &gio::File,
) -> gdk::DragAction {
    let modifiers = target.current_event_state();
    if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
        return gdk::DragAction::COPY;
    }
    if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
        return gdk::DragAction::MOVE;
    }
    let device = |file: &gio::File| {
        file.path()
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|m| m.dev())
    };
    let same_drive = dropped
        .first()
        .and_then(device)
        .is_some_and(|dev| device(destination) == Some(dev));
    if same_drive {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::COPY
    }
}

fn grid_factory(view: Weak<View>, icon: i32) -> gtk::SignalListItemFactory {
    // Names get more room beside bigger icons.
    let chars = 8 + icon / 16;
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, cell| {
        let image = gtk::Image::builder().pixel_size(icon).build();
        image.add_css_class("icon");
        let label = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .justify(gtk::Justification::Center)
            .width_chars(chars)
            .max_width_chars(chars)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.add_css_class("grid-item");
        content.append(&image);
        content.append(&label);
        cell.set_property("child", &content);
        if let Some(view) = view.upgrade() {
            view.attach(content.upcast_ref(), cell, &image);
        }
    });
    factory.connect_bind(|_, cell| {
        let (Some(info), Some(content)) = (item(cell), child::<gtk::Box>(cell)) else {
            return;
        };
        let Some(image) = content.first_child().and_downcast::<gtk::Image>() else {
            return;
        };
        let Some(label) = image.next_sibling().and_downcast::<gtk::Label>() else {
            return;
        };
        label.set_text(&info.display_name());
        View::set_icon(&image, cell, &info);
        set_class(&content, "hidden-file", files::is_hidden(&info));
    });
    factory
}

/// A column of the list: the name with its icon, a detail, or for search results the
/// folder each one is in (`by` None).
fn list_factory(view: Weak<View>, by: Option<SortBy>, icon: i32) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let setup_view = view.clone();
    factory.connect_setup(move |_, cell| {
        let label = gtk::Label::builder()
            .xalign(if by == Some(SortBy::Size) { 1.0 } else { 0.0 })
            // Names keep their start and extension, folders their end, details their start.
            .ellipsize(match by {
                Some(SortBy::Name) => gtk::pango::EllipsizeMode::Middle,
                None => gtk::pango::EllipsizeMode::Start,
                _ => gtk::pango::EllipsizeMode::End,
            })
            .hexpand(true)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let image = gtk::Image::builder().pixel_size(icon).build();
        if by == Some(SortBy::Name) {
            image.add_css_class("icon");
            content.append(&image);
        } else {
            label.add_css_class("dim-label");
            label.add_css_class("numeric");
        }
        content.append(&label);
        cell.set_property("child", &content);
        if let Some(view) = setup_view.upgrade() {
            view.attach(content.upcast_ref(), cell, &image);
        }
    });
    factory.connect_bind(move |_, cell| {
        let (Some(info), Some(content)) = (item(cell), child::<gtk::Box>(cell)) else {
            return;
        };
        let Some(label) = content.last_child().and_downcast::<gtk::Label>() else {
            return;
        };
        let text = match by {
            Some(SortBy::Name) => {
                if let Some(image) = content.first_child().and_downcast::<gtk::Image>() {
                    View::set_icon(&image, cell, &info);
                }
                info.display_name().to_string()
            }
            Some(SortBy::Size) => files::size(&info),
            Some(SortBy::Modified) => files::modified(&info),
            Some(SortBy::Kind) => files::kind(&info),
            None => location(&view, &info),
        };
        label.set_text(&text);
        set_class(&content, "hidden-file", files::is_hidden(&info));
    });
    factory
}

/// Where a search result is, from the folder searched.
fn location(view: &Weak<View>, info: &gio::FileInfo) -> String {
    let parent = files::file(info).and_then(|file| file.parent());
    let root = view.upgrade().and_then(|view| view.directory.file());
    match (parent, root) {
        (Some(parent), Some(root)) => root
            .relative_path(&parent)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| crate::places::name(&parent)),
        _ => String::new(),
    }
}

fn child<T: IsA<gtk::Widget>>(cell: &glib::Object) -> Option<T> {
    cell.property::<Option<gtk::Widget>>("child").and_downcast()
}

fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}
