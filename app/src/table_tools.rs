//! Finding things in the table: the search field, and the menus that filter by
//! status, sort, and copy from a row. None of them asks the cluster for anything.

use std::cell::{Cell, Ref, RefCell};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext as _, Bounds, ClipboardItem, Context, Div, Entity, FocusHandle,
    Focusable as _, FontWeight, InteractiveElement as _, IntoElement as _, MouseDownEvent,
    ParentElement as _, Pixels, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use kybernetra::catalog::Resource;
use kybernetra::health::{has_health, is_node};
use kybernetra::navigation::Scope;
use kybernetra::session::{ListState, Row};
use kybernetra::table_view::{
    SortBy, TableView, extra_column, filter_title as filter_column, has_status_column, printed_row,
    statuses,
};

use crate::shell::Shell;
use crate::theme::selected;
use crate::ui::{button, icon_button, keep_end, once};

actions!(
    kybernetra,
    [
        SearchTable,
        LeaveSearch,
        EscapeSearch,
        ClearFilters,
        OpenStatusMenu,
        OpenSortMenu,
        OpenCopyMenu,
    ]
);

const HINT: &str = "Name or label=value";
/// As high as the kit draws its input, or the table would move when it gets the keys.
const FIELD: Pixels = px(32.);
const MENU_WIDTH: Pixels = px(240.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Status,
    Sort,
    Copy,
}

#[derive(Clone)]
enum Choice {
    /// `None` for all of them.
    Status(Option<String>),
    /// `None` for the order the list came in.
    Sort(Option<SortBy>),
    /// Of the row with this key, if it is still the highlighted one.
    Copy(Field, String),
}

#[derive(Clone, Copy)]
enum Field {
    Name,
    Namespace,
    Uid,
}

impl Field {
    fn of(self, row: &Row) -> Option<&str> {
        let text = match self {
            Field::Name => &row.name,
            Field::Namespace => row.namespace.as_ref()?,
            Field::Uid => &row.uid,
        };
        (!text.is_empty()).then_some(text)
    }
}

struct Entry {
    title: SharedString,
    in_use: bool,
    choice: Choice,
}

/// What was there to choose from when it opened. An update moves nothing in it.
pub(crate) struct ToolMenu {
    tool: Tool,
    entries: Vec<Entry>,
    pub highlight: usize,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _focus_out: Subscription,
}

pub(crate) struct TableTools {
    view: RefCell<TableView>,
    /// The revision of the list that `view` is of. `None` once something else was
    /// asked of it.
    made_of: Cell<Option<u64>>,
    /// What the filters were typed for.
    of: Option<(Resource, Scope)>,
    input: Entity<InputState>,
    query: String,
    /// The text no longer counts, but only a drawing has the window to empty it.
    empty_input: bool,
    pub menu: Option<ToolMenu>,
    anchors: [Rc<Cell<Bounds<Pixels>>>; 3],
    _typed: Subscription,
}

impl TableTools {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(HINT));
        let typed = cx.subscribe(&input, |this, input, event, cx| {
            if let InputEvent::Change = event {
                let query = input.read(cx).value().to_string();
                this.search(query, cx);
            }
        });
        Self {
            view: RefCell::default(),
            made_of: Cell::new(None),
            of: None,
            input,
            query: String::new(),
            empty_input: false,
            menu: None,
            anchors: Default::default(),
            _typed: typed,
        }
    }
}

/// How a column that sorts the table is marked.
pub(crate) fn arrow(descending: bool) -> &'static str {
    if descending { "\u{2193}" } else { "\u{2191}" }
}

fn title(by: &SortBy) -> &str {
    match by {
        SortBy::Namespace => "Namespace",
        SortBy::Name => "Name",
        SortBy::Ready => "Ready",
        SortBy::Status => "Status",
        SortBy::Age => "Age",
        SortBy::Extra(title, _) => title,
    }
}

impl Shell {
    /// Which rows are on screen and in what order. Whoever draws or acts on a row
    /// asks here, so that both mean the same one.
    pub(crate) fn table_view(&self) -> Ref<'_, TableView> {
        let revision = Some(self.session().revision());
        if self.tools.made_of.get() != revision {
            let rows = self.session().rows();
            let mut view = self.tools.view.borrow_mut();
            if matches!(self.session().list(), ListState::Ready(_)) {
                view.forget_lost_column(rows);
            }
            view.rebuild(rows);
            self.tools.made_of.set(revision);
        }
        self.tools.view.borrow()
    }

    /// The rows on screen, in their order.
    pub fn visible_rows(&self) -> Vec<&Row> {
        let (view, rows) = (self.table_view(), self.session().rows());
        let shown = (0..view.len()).filter_map(|ix| rows.get(view.source_index(ix)?));
        shown.collect()
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.tools.input
    }

    /// The open menu over the table: what it offers, and which Enter would choose.
    pub fn table_menu(&self) -> Option<(Tool, Vec<&str>, usize)> {
        let menu = self.tools.menu.as_ref()?;
        let titles = menu.entries.iter().map(|entry| entry.title.as_ref());
        Some((menu.tool, titles.collect(), menu.highlight))
    }

    fn ask_table(&mut self, change: impl FnOnce(&mut TableView), cx: &mut Context<Self>) {
        change(self.tools.view.get_mut());
        self.tools.made_of.set(None);
        self.show_highlight_from_top();
        cx.notify();
    }

    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        if self.tools.query != query {
            #[cfg(feature = "baseline")]
            self.baseline.asks();
            self.ask_table(|view| view.set_query(&query), cx);
            self.tools.query = query;
        }
    }

    pub fn sort_by(&mut self, by: SortBy, cx: &mut Context<Self>) {
        self.ask_table(|view| view.cycle_sort(by), cx);
    }

    fn drop_filters(&mut self, cx: &mut Context<Self>) {
        self.tools.query.clear();
        self.tools.empty_input = true;
        self.ask_table(TableView::clear_filters, cx);
    }

    /// Before a list is read. What was asked of another list means nothing for this
    /// one, but reconnecting reads the same one again.
    pub(crate) fn prepare_tools(&mut self, cx: &mut Context<Self>) {
        let Some(nav) = self.navigation() else {
            return;
        };
        let (kind, scope) = (nav.selected.clone(), nav.scope.clone());
        let was = self.tools.of.replace((kind.clone(), scope.clone()));
        let same_kind = was.as_ref().is_some_and(|was| was.0.same_kind(&kind));
        if !same_kind {
            self.ask_table(|view| view.set_sort(None), cx);
        }
        if !same_kind || was.is_some_and(|was| was.1 != scope) {
            self.drop_filters(cx);
        }
    }

    /// For another context, whose list may never come.
    pub(crate) fn reset_tools(&mut self, cx: &mut Context<Self>) {
        self.tools.of = None;
        self.ask_table(|view| view.set_sort(None), cx);
        self.drop_filters(cx);
    }

    /// Once a frame: takes the text of dropped filters out of the field.
    pub(crate) fn sync_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.tools.empty_input) {
            let input = self.tools.input.clone();
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(crate) fn search_table(
        &mut self,
        _: &SearchTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `?` turns into `/` when Shift is let go first.
        if !self.asks_for_keys() {
            self.focus_search(window, cx);
        }
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.tools.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn leave_search(&mut self, _: &LeaveSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.table_focus().clone().focus(window, cx);
    }

    fn escape_search(&mut self, _: &EscapeSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.key_repeats() {
            return;
        }
        let typed = !self.tools.input.read(cx).value().is_empty();
        if typed || self.table_view().is_filtered() {
            self.drop_filters(cx);
            self.sync_search(window, cx);
        } else {
            self.table_focus().clone().focus(window, cx);
        }
    }

    /// Only with a key pressed anew: one still down has closed something else.
    pub(crate) fn clear_filters(
        &mut self,
        _: &ClearFilters,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.key_repeats() && self.table_view().is_filtered() {
            self.drop_filters(cx);
            self.sync_search(window, cx);
        }
    }

    pub(crate) fn status_menu(
        &mut self,
        _: &OpenStatusMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tool(Tool::Status, window, cx);
    }

    pub(crate) fn sort_menu(
        &mut self,
        _: &OpenSortMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tool(Tool::Sort, window, cx);
    }

    pub(crate) fn copy_menu(
        &mut self,
        _: &OpenCopyMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tool(Tool::Copy, window, cx);
    }

    /// The column that the filter of this kind reads: Type for an Event, Status
    /// for every other kind.
    pub(crate) fn filter_title(&self) -> &'static str {
        self.navigation()
            .map_or("Status", |nav| filter_column(&nav.selected))
    }

    /// Whether the rows of this kind say how they are, or one is filtered by it.
    pub(crate) fn has_status(&self) -> bool {
        let title = self.filter_title();
        if title != "Status" {
            return true;
        }
        let ours = self
            .navigation()
            .is_some_and(|nav| has_health(&nav.selected));
        ours || has_status_column(self.session().rows()) || self.table_view().status().is_some()
    }

    /// Every column that can be sorted by, also one the window has no room for.
    fn sortable(&self) -> Vec<SortBy> {
        let Some(nav) = self.navigation() else {
            return Vec::new();
        };
        let kind = &nav.selected;
        let mut columns = Vec::new();
        columns.extend(nav.mixes_namespaces().then_some(SortBy::Namespace));
        columns.push(SortBy::Name);
        if has_health(kind) {
            columns.extend((!is_node(kind)).then_some(SortBy::Ready));
            columns.push(SortBy::Status);
        }
        if let Some(row) = printed_row(self.session().rows()) {
            let extra = 0..row.extra.columns.len();
            columns.extend(extra.filter_map(|ix| extra_column(row, ix)));
        }
        columns.push(SortBy::Age);
        columns
    }

    /// What each of them is called: those of one title by number, in their order, and the
    /// one that sorts the table with its arrow.
    fn sort_titles(&self) -> Vec<(SortBy, String)> {
        let view = self.table_view();
        let mut columns = self.sortable();
        // Its column may be missing for now.
        let active = view.sort().map(|(by, _)| by.clone());
        columns.extend(active.filter(|active| !columns.contains(active)));
        let titled = columns.iter().enumerate().map(|(ix, by)| {
            let same = |others: &[SortBy]| others.iter().filter(|o| title(o) == title(by)).count();
            let mut said = title(by).to_string();
            if same(&columns) > 1 {
                said += &format!(" ({})", same(&columns[..=ix]));
            }
            if let Some((_, descending)) = view.sort().filter(|(active, _)| active == by) {
                said += &format!(" {}", arrow(*descending));
            }
            (by.clone(), said)
        });
        titled.collect()
    }

    /// The column that sorts the table and which way, if one does.
    pub fn sorted_by(&self) -> Option<String> {
        let active = self.table_view().sort()?.0.clone();
        let mut titles = self.sort_titles().into_iter();
        titles.find_map(|(by, title)| (by == active).then_some(title))
    }

    fn entries(&self, tool: Tool) -> Vec<Entry> {
        let view = self.table_view();
        match tool {
            Tool::Status => {
                if !self.has_status() {
                    return Vec::new();
                }
                let title = self.filter_title();
                let mut found = statuses(self.session().rows(), title);
                // Its last row may be gone.
                let active = view.status().map(String::from);
                found.extend(active.filter(|active| !found.contains(active)));
                let any = format!("Any {}", title.to_lowercase());
                let all = std::iter::once(None);
                all.chain(found.into_iter().map(Some))
                    .map(|status| Entry {
                        title: status.clone().unwrap_or_else(|| any.clone()).into(),
                        in_use: status.as_deref() == view.status(),
                        choice: Choice::Status(status),
                    })
                    .collect()
            }
            Tool::Sort => {
                let none = Entry {
                    title: "As listed".into(),
                    in_use: view.sort().is_none(),
                    choice: Choice::Sort(None),
                };
                let columns = self.sort_titles().into_iter().map(|(by, title)| Entry {
                    title: title.into(),
                    in_use: view.sort().is_some_and(|(active, _)| *active == by),
                    choice: Choice::Sort(Some(by)),
                });
                std::iter::once(none).chain(columns).collect()
            }
            Tool::Copy => {
                let fields = [
                    ("Name", Field::Name),
                    ("Namespace", Field::Namespace),
                    ("UID", Field::Uid),
                ];
                let row = self.highlighted_row();
                let known = row.into_iter().flat_map(|row| {
                    fields.iter().filter_map(|(title, field)| {
                        Some(Entry {
                            title: format!("{title}: {}", field.of(row)?).into(),
                            in_use: false,
                            choice: Choice::Copy(*field, row.key().into_owned()),
                        })
                    })
                });
                known.collect()
            }
        }
    }

    fn open_tool(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.entries(tool);
        if entries.is_empty() || self.tools.menu.is_some() {
            return;
        }
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |_, _, window, cx| {
            // Another app in front is no reason to close.
            if window.is_window_active() {
                cx.defer_in(window, |this, window, cx| this.close_tool(window, cx));
            }
        });
        focus.focus(window, cx);
        let highlight = entries.iter().position(|entry| entry.in_use).unwrap_or(0);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(highlight);
        self.tools.menu = Some(ToolMenu {
            tool,
            entries,
            highlight,
            scroll,
            focus,
            _focus_out: focus_out,
        });
        cx.notify();
    }

    /// Once a frame: closes the menu of what to copy once its row left the table,
    /// so that it names nothing that may no longer be read.
    pub(crate) fn sync_copy_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self
            .tools
            .menu
            .as_ref()
            .and_then(|menu| menu.entries.first());
        let Some(Choice::Copy(_, key)) = entry.map(|entry| &entry.choice) else {
            return;
        };
        if self.highlighted_row().is_none_or(|row| *row.key() != **key) {
            self.close_tool(window, cx);
        }
    }

    pub(crate) fn close_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.tools.menu.take() else {
            return;
        };
        // Unless something else was given the keys meanwhile.
        if menu.focus.is_focused(window) {
            self.table_focus().clone().focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn choose_tool(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let menu = self.tools.menu.as_ref();
        let choice = menu.and_then(|menu| Some(menu.entries.get(ix)?.choice.clone()));
        self.close_tool(window, cx);
        match choice {
            Some(Choice::Status(status)) => {
                let title = self.filter_title();
                self.ask_table(|view| view.set_status(title, status), cx)
            }
            Some(Choice::Sort(Some(by))) => self.sort_by(by, cx),
            Some(Choice::Sort(None)) => self.ask_table(|view| view.set_sort(None), cx),
            Some(Choice::Copy(field, key)) => {
                let row = self.highlighted_row().filter(|row| row.key() == key);
                if let Some(text) = row.and_then(|row| field.of(row)) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
                }
            }
            None => {}
        }
    }

    /// The kit's input is a stop for Tab, which goes between the table and the details
    /// alone. So it is there only while it has the keys, and else its likeness.
    fn render_field(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let icon = Icon::new(IconName::Search).size(px(14.)).text_color(muted);
        let input = &self.tools.input;
        if input.focus_handle(cx).is_focused(window) {
            let input = Input::new(input).prefix(icon).cleanable(true);
            return input.h(FIELD).into_any_element();
        }
        let query = SharedString::from(&self.tools.query);
        let empty = query.is_empty();
        h_flex()
            .id("search-field")
            .debug_selector(|| "search-field".into())
            .role(Role::TextInput)
            .aria_label("Search by name, namespace or label")
            .h(FIELD)
            .px(px(9.))
            .gap(px(6.))
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .cursor_text()
            .hover(move |field| field.border_color(muted))
            .child(icon.flex_none())
            .child(if empty {
                div().flex_1().truncate().text_color(muted).child(HINT)
            } else {
                div().flex_1().truncate().child(query)
            })
            .children((!empty).then(|| {
                icon_button("search-clear", IconName::X, "Clear the search", None, cx)
                    .h(px(20.))
                    .w(px(20.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation(); // the field would take the keys
                        this.tools.empty_input = true;
                        this.search(String::new(), cx);
                    }))
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                if !this.swallowed_click() {
                    this.focus_search(window, cx);
                }
            }))
            .into_any_element()
    }

    /// The line over the table. The field lies outside the context of the table, or
    /// its letters would be the table's keys.
    pub(crate) fn render_tools(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let search = div()
            .key_context("TableSearch")
            .debug_selector(|| "table-search".into())
            .on_action(cx.listener(Self::leave_search))
            .on_action(cx.listener(Self::escape_search))
            .flex_1()
            .min_w(px(110.))
            .max_w(px(320.))
            .child(self.render_field(window, cx));
        let title = self.filter_title();
        let status = self.table_view().status().map(|s| format!("{title}: {s}"));
        let sort = self.sorted_by().map(|by| format!("Sort: {by}"));
        let filter = self.has_status().then(|| {
            button(
                "table-status",
                IconName::ListFilter,
                status.unwrap_or_else(|| title.into()),
                Some("f"),
                cx,
            )
        });
        let sort = button(
            "table-sort",
            IconName::ArrowUpDown,
            sort.unwrap_or_else(|| "Sort".into()),
            Some("s"),
            cx,
        );
        let copy = self
            .highlighted_row()
            .map(|_| button("table-copy", IconName::Copy, "Copy", Some("c"), cx));
        let buttons = [
            filter.map(|button| (Tool::Status, button)),
            Some((Tool::Sort, sort)),
            copy.map(|button| (Tool::Copy, button)),
        ];
        let buttons = buttons.into_iter().flatten().map(|(tool, button)| {
            button
                .relative()
                .child(Self::anchor(&self.tools.anchors[tool as usize]))
                .on_click(cx.listener(once(move |this, window, cx| {
                    if !this.swallowed_click() {
                        this.open_tool(tool, window, cx);
                    }
                })))
        });
        let buttons: Vec<_> = buttons.collect();
        let refresh = self.navigation().map(|_| {
            icon_button(
                "table-refresh",
                IconName::RefreshCw,
                "Refresh",
                Some("r"),
                cx,
            )
            .on_click(cx.listener(once(|this, _, cx| {
                if !this.swallowed_click() {
                    this.refresh_table(cx);
                }
            })))
        });
        h_flex()
            .debug_selector(|| "table-tools".into())
            .flex_none()
            .flex_wrap()
            .gap(px(6.))
            .pl(px(12.))
            .pr(px(14.))
            .pb(px(8.))
            .child(search)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        this.table_focus().clone().focus(window, cx);
                    }))
                    .children(buttons)
                    .children(refresh),
            )
    }

    /// Lies over the whole window, so that the click which closes the menu presses
    /// nothing else.
    pub(crate) fn tool_backdrop(cx: &mut Context<Self>) -> Div {
        div()
            .occlude()
            .absolute()
            .inset_0()
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, window, cx| {
                window.prevent_default(); // the keys go back to the table
                this.close_tool(window, cx);
            }))
    }

    pub(crate) fn render_tool_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let menu = self.tools.menu.as_ref()?;
        let at = self.tools.anchors[menu.tool as usize].get();
        let theme = cx.theme();
        let (hover, accent, active) = (theme.list_hover, theme.primary, selected(cx));
        let (popover, border) = (theme.popover, theme.border);
        let rows = menu.entries.iter().enumerate().map(|(ix, entry)| {
            h_flex()
                .id(("tool", ix))
                .debug_selector(move || format!("tool-{ix}"))
                .flex_none()
                .h(px(28.))
                .px(px(8.))
                .gap(px(8.))
                .rounded(px(5.))
                .cursor_pointer()
                .map(|row| {
                    if menu.highlight == ix {
                        row.bg(active)
                    } else {
                        row.hover(|row| row.bg(hover))
                    }
                })
                .child(keep_end(div()).flex_1().child(entry.title.clone()))
                .children(entry.in_use.then(|| {
                    div()
                        .flex_none()
                        .text_color(accent)
                        .font_weight(FontWeight::BOLD)
                        .child("\u{2713}")
                }))
                .on_click(cx.listener(once(move |this, window, cx| {
                    this.choose_tool(ix, window, cx);
                })))
        });
        let rows: Vec<_> = rows.collect();
        let size = window.viewport_size();
        let left = at.left().min(size.width - MENU_WIDTH - px(8.)).max(px(8.));
        Some(
            v_flex()
                .id("table-menu")
                .debug_selector(|| "table-menu".into())
                .key_context("TableMenu")
                .track_focus(&menu.focus)
                .on_action(cx.listener(Self::menu_up))
                .on_action(cx.listener(Self::menu_down))
                .on_action(cx.listener(Self::menu_confirm))
                .on_action(cx.listener(Self::menu_cancel))
                .occlude()
                .absolute()
                .left(left)
                .top(at.bottom() + px(4.))
                .w(MENU_WIDTH)
                .max_h(size.height * 0.5)
                .p(px(6.))
                .bg(popover)
                .border_1()
                .border_color(border)
                .rounded(px(8.))
                .shadow_lg()
                .overflow_y_scroll()
                .track_scroll(&menu.scroll)
                .children(rows),
        )
    }

    pub(crate) fn step_tool(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &mut self.tools.menu else {
            return false;
        };
        if let Some(to) = Self::step(Some(menu.highlight), menu.entries.len(), down) {
            menu.highlight = to;
            menu.scroll.scroll_to_item(to);
        }
        cx.notify();
        true
    }
}
