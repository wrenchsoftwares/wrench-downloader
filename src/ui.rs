use crate::engine::{DownloadStore, EngineHandle, EngineCommand, UiEvent};
use crate::localization::Localization;
use crate::model::{self, DownloadItem, DownloadStatus, Settings};
use gpui::prelude::FluentBuilder;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::label::Label;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::IconName;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, Theme, ThemeMode};
use gpui_kit::*;
use parking_lot::Mutex;

/// Godot-style `text_direction = auto`: the paragraph starts at the edge its
/// first strong character reads from. Arabic/Hebrew starts right, Latin/CJK
/// starts left; digits and punctuation are skipped.
pub(crate) fn natural_text_align(text: &str) -> TextAlign {
    for c in text.chars() {
        let u = c as u32;
        let rtl = (0x0590..=0x08FF).contains(&u)   // Hebrew, Arabic, Syriac, Thaana
            || (0xFB1D..=0xFDFF).contains(&u)       // Arabic presentation forms
            || (0xFE70..=0xFEFF).contains(&u);
        if rtl { return TextAlign::Right; }
        let ltr = c.is_ascii_alphabetic()
            || (0x00C0..=0x024F).contains(&u)       // Latin extended
            || (0x0370..=0x052F).contains(&u)       // Greek / Cyrillic
            || (0x4E00..=0x9FFF).contains(&u);      // CJK
        if ltr { return TextAlign::Left; }
    }
    TextAlign::Left
}

use std::sync::Arc;

#[derive(Clone)]
pub struct AppRuntime {
    pub store: DownloadStore,
    pub engine: EngineHandle,
    pub settings: Arc<Mutex<Settings>>,
    pub localization: Arc<Localization>,
    pub ui_tx: tokio::sync::mpsc::UnboundedSender<UiEvent>,
}

struct TorrentPickerState {
    id: String,
    name: String,
    files: Vec<(String, u64, bool)>,
}

pub struct AppView {
    runtime: AppRuntime,
    url_input: Entity<InputState>,
    settings_folder: Entity<InputState>,
    settings_dirty: bool,
    status: String,
    queue_paused: bool,
    settings_open: bool,
    settings_draft: Settings,
    settings_original: Settings,
    about_open: bool,
    torrent_picker: Option<TorrentPickerState>,
    confirm_delete: Option<String>,
    settings_tab: usize,
    table: Entity<TableState<DownloadsDelegate>>,
    table_widths: Arc<Mutex<Vec<Pixels>>>,
    downloads_input: Entity<InputState>,
    fragments_input: Entity<InputState>,
    rate_input: Entity<InputState>,
    retry_input: Entity<InputState>,
}

impl AppView {
    pub fn new(
        runtime: AppRuntime,
        url_input: Entity<InputState>,
        settings_folder: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let status = runtime.localization.get("main.ready");
        let settings = runtime.settings.lock().clone();
        let mut delegate = DownloadsDelegate::new(runtime.clone(), cx);
        let table_widths = Arc::new(Mutex::new(
            delegate.columns.iter().map(|column| column.width).collect::<Vec<_>>()
        ));
        delegate.widths = table_widths.clone();
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .col_resizable(true)
                .sortable(true)
                .row_selectable(false)
                .col_selectable(false)
                .cell_selectable(false)
                .select_on_modifier_click(false)
        });
        cx.subscribe(&table, |this, _, event: &TableEvent, cx| {
            if let TableEvent::ColumnWidthsChanged(widths) = event {
                *this.table_widths.lock() = widths.clone();
                cx.notify();
            }
        }).detach();
        // NumberInput keeps both paths: type a value or use its step buttons.
        let number = |value: i32, min: f64, max: f64, step: f64, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx)
                .default_value(value.to_string())
                .min(min).max(max).step(step))
        };
        let downloads_input = number(settings.maximum_concurrent_downloads, 1., 8., 1., window, cx);
        let fragments_input = number(settings.concurrent_fragments, 1., 32., 1., window, cx);
        let rate_input = number(settings.maximum_download_rate_kbps, 0., 1_000_000., 1_000., window, cx);
        let retry_input = number(settings.auto_retry_count, 0., 10., 1., window, cx);

        cx.subscribe_in(&downloads_input, window, |this, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Focus => {
                    // Defer to the next frame so a click's caret placement
                    // cannot override the selection.
                    let input = input.clone();
                    cx.on_next_frame(window, move |_, window, cx| {
                        input.update(cx, |state, scx| state.select_all(window, scx));
                    });
                }
                InputEvent::Change => {
                    this.settings_draft.maximum_concurrent_downloads =
                        input.read(cx).value().parse::<i32>().unwrap_or(1).clamp(1, 8);
                    cx.notify();
                }
                _ => {}
            }
        }).detach();
        cx.subscribe_in(&fragments_input, window, |this, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Focus => {
                    // Defer to the next frame so a click's caret placement
                    // cannot override the selection.
                    let input = input.clone();
                    cx.on_next_frame(window, move |_, window, cx| {
                        input.update(cx, |state, scx| state.select_all(window, scx));
                    });
                }
                InputEvent::Change => {
                    this.settings_draft.concurrent_fragments =
                        input.read(cx).value().parse::<i32>().unwrap_or(1).clamp(1, 32);
                    cx.notify();
                }
                _ => {}
            }
        }).detach();
        cx.subscribe_in(&rate_input, window, |this, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Focus => {
                    // Defer to the next frame so a click's caret placement
                    // cannot override the selection.
                    let input = input.clone();
                    cx.on_next_frame(window, move |_, window, cx| {
                        input.update(cx, |state, scx| state.select_all(window, scx));
                    });
                }
                InputEvent::Change => {
                    this.settings_draft.maximum_download_rate_kbps =
                        input.read(cx).value().parse::<i32>().unwrap_or(0).clamp(0, 1_000_000);
                    cx.notify();
                }
                _ => {}
            }
        }).detach();
        cx.subscribe_in(&retry_input, window, |this, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Focus => {
                    // Defer to the next frame so a click's caret placement
                    // cannot override the selection.
                    let input = input.clone();
                    cx.on_next_frame(window, move |_, window, cx| {
                        input.update(cx, |state, scx| state.select_all(window, scx));
                    });
                }
                InputEvent::Change => {
                    this.settings_draft.auto_retry_count =
                        input.read(cx).value().parse::<i32>().unwrap_or(0).clamp(0, 10);
                    cx.notify();
                }
                _ => {}
            }
        }).detach();

        Self {
            runtime,
            url_input,
            settings_folder,
            settings_dirty: false,
            status,
            queue_paused: false,
            settings_open: false,
            settings_draft: Settings::default(),
            settings_original: Settings::default(),
            about_open: false,
            torrent_picker: None,
            confirm_delete: None,
            settings_tab: 0,
            table,
            table_widths,
            downloads_input,
            fragments_input,
            rate_input,
            retry_input,
        }
    }

    fn tr(&self, key: &str) -> String { self.runtime.localization.get(key) }

    fn fmt(&self, key: &str, args: &[&str]) -> String { self.runtime.localization.format(key, args) }

    /// Engine status/speed text is plain English; resolve it at render time.
    fn tr_status(&self, text: &str) -> String { self.runtime.localization.translate_text(text) }

    /// Re-read the store into the table's view-local snapshot after a change.
    fn refresh_table(&self, cx: &mut Context<Self>) {
        self.table.update(cx, |state, cx| {
            state.delegate_mut().refresh();
            cx.notify();
        });
    }

    /// Column headers are cached in the delegate, so a language switch must
    /// re-translate them rather than rebuilding the table state.
    fn refresh_table_language(&self, cx: &mut Context<Self>) {
        self.table.update(cx, |state, cx| {
            state.delegate_mut().refresh_language();
            cx.notify();
        });
    }

    /// Keep the number fields in step with the draft when the dialog opens or
    /// is cancelled; their change events then keep the draft current while open.
    fn sync_number_inputs(&self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.settings_draft.clone();
        self.downloads_input.update(cx, |state, scx| {
            state.set_value(draft.maximum_concurrent_downloads.to_string(), window, scx)
        });
        self.fragments_input.update(cx, |state, scx| {
            state.set_value(draft.concurrent_fragments.to_string(), window, scx)
        });
        self.rate_input.update(cx, |state, scx| {
            state.set_value(draft.maximum_download_rate_kbps.to_string(), window, scx)
        });
        self.retry_input.update(cx, |state, scx| {
            state.set_value(draft.auto_retry_count.to_string(), window, scx)
        });
    }

    /// InputState caches its placeholder, so a live language switch must push
    /// the translated placeholder into the input explicitly.
    fn update_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.runtime.localization.get("main.urlPlaceholder");
        self.url_input.update(cx, |s, cx| s.set_placeholder(text, window, cx));
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        let original = self.runtime.settings.lock().clone();
        self.settings_draft = original.clone();
        self.settings_original = original;
        self.settings_open = true;
        self.settings_dirty = true;
        cx.notify();
    }

    /// Close without committing: put the live theme/language back to what was
    /// active when the dialog opened, and drop all other draft edits.
    fn cancel_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let original = self.settings_original.clone();
        self.settings_draft = original.clone();
        self.settings_dirty = true;
        self.settings_open = false;
        apply_language(&self.runtime.localization, &original.language, cx);
        self.refresh_table_language(cx);
        apply_theme(&original.app_theme, cx);
        self.update_placeholder(window, cx);
        self.status = self.tr("main.settingsCancelled");
        self.settings_folder.update(cx, |s, cx| s.set_value(original.download_folder, window, cx));
        cx.notify();
    }

    pub fn handle_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        match event {
            UiEvent::ItemUpdated(_) => {
                self.refresh_table(cx);
                cx.notify();
            }
            UiEvent::DownloadsChanged => {
                model::save_history(&self.snapshot_items());
                self.refresh_table(cx);
                cx.notify();
            }
            UiEvent::Status(text) => { self.status = self.tr_status(&text); cx.notify(); }
            UiEvent::QueuePaused(paused) => { self.queue_paused = paused; cx.notify(); }
            UiEvent::Completed(id) => {
                if let Some(item) = self.runtime.store.find(&id) {
                    let name = item.lock().title.clone();
                    self.status = self.fmt("main.completedStatus", &[&name]);
                }
                model::save_history(&self.snapshot_items());
                self.refresh_table(cx);
                cx.notify();
            }
            UiEvent::Failed(_) => {
                self.status = self.tr("main.failedStatus");
                model::save_history(&self.snapshot_items());
                self.refresh_table(cx);
                cx.notify();
            }
            UiEvent::BridgeDownload { item, prompt } => {
                let should_prompt = prompt && self.runtime.settings.lock().show_download_dialog;
                if should_prompt {
                    crate::paths::log_line(&format!("prompt shown for {}", item.id));
                    match crate::prompt::open_prompt_window(self.runtime.clone(), item.clone(), cx) {
                        Ok(_) => crate::paths::log_line("prompt window opened"),
                        Err(e) => crate::paths::log_line(&format!("prompt window FAILED: {}", e)),
                    }
                } else {
                    self.runtime.store.add(item.clone(), true);
                    self.runtime.engine.start(&item.id);
                    model::save_history(&self.snapshot_items());
                }
                self.refresh_table(cx);
                cx.notify();
            }
            UiEvent::TrayExit => {
                // Handled by the main event loop (calls cx.quit()).
            }
            UiEvent::TraySettings => self.open_settings(cx),
            UiEvent::TorrentFiles { id, name, files } => {
                self.torrent_picker = Some(TorrentPickerState {
                    id, name,
                    files: files.into_iter().map(|(p, l)| (p, l, true)).collect(),
                });
                cx.notify();
            }
        }
    }

    fn snapshot_items(&self) -> Vec<DownloadItem> {
        self.runtime.store.list().iter().map(|i| i.lock().clone()).collect()
    }

    fn add_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            self.status = self.tr("main.invalidUrl");
            cx.notify();
            return;
        }
        self.url_input.update(cx, |state, cx| state.set_value("", window, cx));
        let quality = self.runtime.settings.lock().default_quality.clone();
        let mut item = DownloadItem::new(&url, title_from_url(&url));
        item.quality = quality;
        item.status_text = self.tr("download.queued");
        if url.to_ascii_lowercase().starts_with("magnet:") { item.is_torrent = true; }
        self.runtime.store.add(item.clone(), true);
        self.runtime.engine.start(&item.id);
        self.status = self.fmt("main.started", &[&url]);
        model::save_history(&self.snapshot_items());
        cx.notify();
    }

    fn remove_selected(&mut self) {
        let ids: Vec<String> = self.runtime.store.list().iter()
            .filter(|i| i.lock().selected).map(|i| i.lock().id.clone()).collect();
        let count = ids.len().to_string();
        for id in ids { self.runtime.engine.tx.send(EngineCommand::Remove(id)).ok(); }
        self.status = self.fmt("main.removedItems", &[&count]);
        model::save_history(&self.snapshot_items());
    }

    fn remove_completed(&self) {
        let ids: Vec<String> = self.runtime.store.list().iter()
            .filter(|i| i.lock().status == DownloadStatus::Completed).map(|i| i.lock().id.clone()).collect();
        for id in ids { self.runtime.engine.tx.send(EngineCommand::Remove(id)).ok(); }
    }

    fn remove_all(&self) {
        let ids: Vec<String> = self.runtime.store.list().iter().map(|i| i.lock().id.clone()).collect();
        for id in ids { self.runtime.engine.tx.send(EngineCommand::Remove(id)).ok(); }
    }

    fn open_folder(&self) {
        let folder = self.runtime.settings.lock().download_folder.clone();
        #[cfg(target_os = "windows")]
        std::process::Command::new("explorer.exe").arg(&folder).spawn().ok();
        #[cfg(not(target_os = "windows"))]
        { let _ = folder; }
    }

    fn save_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_draft.download_folder = self.settings_folder.read(cx).value().trim().to_string();
        let draft = self.settings_draft.clone();
        *self.runtime.settings.lock() = draft.clone();
        draft.save();
        apply_language(&self.runtime.localization, &draft.language, cx);
        self.refresh_table_language(cx);
        apply_theme(&draft.app_theme, cx);
        self.update_placeholder(window, cx);
        self.settings_open = false;
        self.status = self.fmt("main.settingsSaved", &[&draft.download_folder]);
        model::save_history(&self.snapshot_items());
        let _ = window;
        cx.notify();
    }
}

fn title_from_url(url: &str) -> String {
    url::Url::parse(url).ok()
        .and_then(|u| u.path().rsplit('/').find(|s| !s.is_empty()).map(|s| s.to_string()))
        .filter(|s| s.contains('.'))
        .unwrap_or_else(|| "Video_Download".into())
}

/// Apply a locale to the UI immediately. Layout direction is app-global;
/// translated strings come from the shared Localization instance.
pub fn apply_language(localization: &Localization, lang: &str, cx: &mut App) {
    localization.reload(lang);
    gpui_kit::base::LayoutDirection::from_locale(lang).set_global(cx);
}

/// Apply a display-mode choice immediately to every window.
pub fn apply_theme(theme: &str, cx: &mut App) {
    match theme {
        "light" => Theme::change(ThemeMode::Light, None, cx),
        "dark" => Theme::change(ThemeMode::Dark, None, cx),
        _ => Theme::sync_system_appearance(None, cx),
    }
}

fn theme_selected(_value: &str, this: &mut AppView, _window: &mut Window, cx: &mut Context<AppView>) {
    let theme = this.settings_draft.app_theme.clone();
    apply_theme(&theme, cx);
}

fn language_selected(_value: &str, this: &mut AppView, window: &mut Window, cx: &mut Context<AppView>) {
    let lang = this.settings_draft.language.clone();
    apply_language(&this.runtime.localization, &lang, cx);
    this.refresh_table_language(cx);
    this.update_placeholder(window, cx);
}

// ---------------------------------------------------------------------------
// Render
// ---------------------------------------------------------------------------

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::env::var_os("WD_MINIMAL_UI").is_some() {
            return div().size_full().child("minimal UI").into_any_element();
        }
        let theme = cx.theme().clone();
        let mut root = div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .flex().flex_col();
        root = root.child(self.render_header(cx));
        root = root.child(self.render_toolbar(cx));
        root = root.child(self.render_list(cx));
        root = root.child(self.render_footer(cx));

        // Overlays
        if self.settings_open { root = root.child(self.render_settings(window, cx)); }
        if self.about_open { root = root.child(self.render_about(cx)); }
        if let Some(picker) = self.torrent_picker.as_ref() { root = root.child(self.render_torrent_picker(picker, cx)); }
        if self.confirm_delete.is_some() { root = root.child(self.render_confirm_delete(cx)); }
        root.into_any_element()
    }
}

impl AppView {
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        div().flex_row_dir(cx).items_center().gap_3().px_5().py_3()
            .border_b_1().border_color(theme.border)
            .child(Label::new("🔧").text_xl())
            .child(Label::new(self.tr("app.title")).text_lg())
            .child(Label::new(self.fmt("main.version", &["26.4.6"])).text_xs().text_color(theme.muted_foreground))
            .child(div().flex_1())
            // Natural alignment: Arabic starts at the right edge, Latin URLs
            // stay left. BiDi levels come from the fork's gpui-bidi layer.
            .child(Input::new(&self.url_input).w(px(360.)).text_align({
                let value = self.url_input.read(cx).value();
                if value.is_empty() {
                    natural_text_align(&self.tr("main.urlPlaceholder"))
                } else {
                    natural_text_align(&value)
                }
            }))
            .child(Button::new("add-download").primary().label(self.tr("main.add"))
                .on_click(cx.listener(|this, _, window, cx| this.add_url(window, cx))))
            .child(Button::new("open-folder").label(self.tr("main.openFolder"))
                .on_click(cx.listener(|this, _, _, _| this.open_folder())))
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let items = self.runtime.store.list();
        let selected = items.iter().filter(|i| i.lock().selected).count();
        let active = items.iter().filter(|i| i.lock().status.is_active()).count();
        div().flex_row_dir(cx).items_center().gap_2().px_5().py_2()
            .bg(theme.background)
            .border_b_1().border_color(theme.border)
            .child(Label::new(self.fmt("main.count", &[&items.len().to_string(), &active.to_string(), &selected.to_string()])).text_sm())
            .child(Button::new("remove-selected").label(self.tr("main.removeSelected"))
                .disabled(selected == 0)
                .on_click(cx.listener(|this, _, _, _| this.remove_selected())))
            .child(Button::new("remove-completed").label(self.tr("main.removeCompleted"))
                .on_click(cx.listener(|this, _, _, _| this.remove_completed())))
            .child(Button::new("remove-all").label(self.tr("main.removeAll"))
                .on_click(cx.listener(|this, _, _, _| this.remove_all())))
            .child(div().flex_1())
            .child(Label::new(if self.queue_paused { self.tr("queue.paused") } else { format!("● {}", self.tr("main.listening")) }).text_sm()
                .text_color(if self.queue_paused { theme.muted_foreground } else { theme.accent }))
            .child(Button::new("queue-toggle").label(if self.queue_paused { self.tr("queue.start") } else { self.tr("queue.pause") })
                .on_click(cx.listener(|this, _, _, _| {
                    this.queue_paused = !this.queue_paused;
                    this.runtime.engine.set_queue_paused(this.queue_paused);
                })))
            .child(Button::new("settings").label(self.tr("main.settings"))
                .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))))
            .child(Button::new("about").label(self.tr("main.aboutTitle"))
                .on_click(cx.listener(|this, _, _, cx| { this.about_open = true; cx.notify(); })))
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        if self.runtime.store.list().is_empty() {
            return div().flex_1().min_h_0().items_center().justify_center().py_16()
                .child(Label::new(self.tr("main.listEmptyHint"))
                    .text_color(theme.muted_foreground))
                .into_any_element();
        }
        div().flex_1().min_h_0().px_4().pb_4()
            .child(DataTable::new(&self.table).with_size(px(32.)).stripe(false).bordered(false))
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        div().px_5().py_2().border_t_1().border_color(theme.border)
            .child(Label::new(&self.status).text_sm().text_color(theme.muted_foreground))
            .into_any_element()
    }
}

/// View-local data source for the downloads table. The store owns the
/// downloads; this delegate owns only the sorted snapshot, column geometry,
/// and cell presentation.
struct DownloadsDelegate {
    runtime: AppRuntime,
    items: Vec<Arc<Mutex<DownloadItem>>>,
    columns: Vec<Column>,
    widths: Arc<Mutex<Vec<Pixels>>>,
    sort_ix: usize,
    sort_desc: bool,
}

impl DownloadsDelegate {
    fn new(runtime: AppRuntime, cx: &mut App) -> Self {
        let tr = |key: &str| runtime.localization.get(key);
        let make = |key: &str, name: String, width: f32, sortable: bool, right: bool| {
            let mut column = Column::new(key, name)
                .width(px(width)).min_width(px(80.)).resizable(true).selectable(false);
            if sortable { column = column.sortable(); }
            if right { column = column.text_right(); }
            column
        };
        let columns = vec![
            make("select", String::new(), 56., false, false),
            make("name", tr("table.fileName"), 300., true, false),
            make("folder", tr("table.folder"), 120., true, false),
            make("size", tr("table.size"), 220., true, true),
            make("progress", tr("table.progress"), 150., true, false),
            make("speed", tr("table.speed"), 130., true, true),
            make("eta", tr("table.eta"), 110., true, false),
            make("status", tr("table.status"), 280., true, false),
            make("added", tr("table.dateAdded"), 210., true, false).descending(),
            make("actions", tr("table.actions"), 130., false, true),
        ];
        let mut delegate = Self {
            runtime,
            items: Vec::new(),
            columns,
            widths: Arc::new(Mutex::new(Vec::new())),
            sort_ix: 8,
            sort_desc: true,
        };
        let _ = cx;
        delegate.refresh();
        delegate
    }

    fn refresh(&mut self) {
        self.items = self.runtime.store.list();
        self.apply_sort();
    }

    /// Re-translate cached header names after a language switch. Keys stay
    /// stable, so sorting, resizing, and selection are unaffected.
    fn refresh_language(&mut self) {
        let loc = self.runtime.localization.clone();
        const KEYS: [&str; 10] = [
            "", "table.fileName", "table.folder", "table.size", "table.progress",
            "table.speed", "table.eta", "table.status", "table.dateAdded", "table.actions",
        ];
        for (column, key) in self.columns.iter_mut().zip(KEYS) {
            column.name = if key.is_empty() { "".into() } else { loc.get(key).into() };
        }
    }

    fn snapshot(&self, row_ix: usize) -> Option<DownloadItem> {
        self.items.get(row_ix).map(|item| item.lock().clone())
    }

    /// Display name: finished files show the name on disk, active ones the
    /// title they were started with.
    fn file_name(item: &DownloadItem) -> String {
        if !item.save_path.is_empty() {
            if let Some(name) = std::path::Path::new(&item.save_path).file_name() {
                let name = name.to_string_lossy().into_owned();
                if !name.is_empty() { return name; }
            }
        }
        item.title.clone()
    }

    fn folder_name(item: &DownloadItem, default_folder: &str) -> String {
        if !item.target_folder.is_empty() { return item.target_folder.clone(); }
        if !item.save_path.is_empty() {
            if let Some(parent) = std::path::Path::new(&item.save_path).parent() {
                let folder = parent.to_string_lossy().into_owned();
                if !folder.is_empty() { return folder; }
            }
        }
        default_folder.to_string()
    }

    /// Only the directory name reads well in a narrow, scannable column.
    fn folder_label(item: &DownloadItem, default_folder: &str) -> String {
        let folder = Self::folder_name(item, default_folder);
        std::path::Path::new(&folder)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or(folder)
    }

    /// Width of a single line as drawn with the current theme font, used to
    /// reserve exactly the space a label needs inside a cell.
    fn text_width(&self, text: &str, window: &mut Window, cx: &mut App) -> Pixels {
        let run = TextRun {
            len: text.len(),
            font: Font::default(),
            color: cx.theme().foreground,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window.text_system()
            .shape_line(text.into(), cx.theme().font_size, &[run], None)
            .width
    }

    fn added_label(item: &DownloadItem) -> String {
        match chrono::DateTime::parse_from_rfc3339(&item.created_at) {
            Ok(date) => date.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S").to_string(),
            Err(_) => item.created_at.clone(),
        }
    }

    /// First number plus unit in a display string ("8.4 MB/s" → 8.4e6).
    fn parse_amount(text: &str) -> f64 {
        let number: f64 = text
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .find(|part| !part.is_empty())
            .and_then(|part| part.parse().ok())
            .unwrap_or(0.0);
        let upper = text.to_ascii_uppercase();
        if upper.contains("GB") { number * 1_000_000_000.0 }
        else if upper.contains("MB") { number * 1_000_000.0 }
        else if upper.contains("KB") { number * 1_000.0 }
        else { number }
    }

    /// Plain text for a cell, reused by sorting, measuring, and a11y labels.
    fn cell_text(&self, row_ix: usize, key: &str) -> String {
        let Some(item) = self.snapshot(row_ix) else { return String::new() };
        let loc = &self.runtime.localization;
        let folder = self.runtime.settings.lock().download_folder.clone();
        match key {
            "select" => String::new(),
            "name" => Self::file_name(&item),
            "folder" => Self::folder_label(&item, &folder),
            "size" => item.size_text.clone(),
            "progress" => format!("{:.0}%", item.progress),
            "speed" => loc.translate_text(&item.speed_text),
            "eta" => loc.translate_text(&item.eta_text),
            "status" => if item.status == DownloadStatus::Completed {
                loc.get("download.completed")
            } else {
                loc.translate_text(&item.status_text)
            },
            "added" => Self::added_label(&item),
            "actions" => if item.status != DownloadStatus::Completed {
                item.action_glyph().to_string()
            } else {
                String::new()
            },
            _ => String::new(),
        }
    }

    /// Sort the view-local copy; the store's order is never touched.
    fn apply_sort(&mut self) {
        let ix = self.sort_ix;
        let descending = self.sort_desc;
        let default_folder = self.runtime.settings.lock().download_folder.clone();
        let loc = self.runtime.localization.clone();
        self.items.sort_by(|a, b| {
            if Arc::ptr_eq(a, b) { return std::cmp::Ordering::Equal; }
            let av = a.lock();
            let bv = b.lock();
            let order = match ix {
                1 => Self::file_name(&av).cmp(&Self::file_name(&bv)),
                2 => Self::folder_label(&av, &default_folder)
                    .cmp(&Self::folder_label(&bv, &default_folder)),
                3 => {
                    let size = |item: &DownloadItem| if item.expected_bytes > 0 {
                        item.expected_bytes as f64
                    } else {
                        Self::parse_amount(&item.size_text)
                    };
                    size(&av).partial_cmp(&size(&bv)).unwrap_or(std::cmp::Ordering::Equal)
                }
                4 => av.progress.partial_cmp(&bv.progress).unwrap_or(std::cmp::Ordering::Equal),
                5 => Self::parse_amount(&loc.translate_text(&av.speed_text))
                    .partial_cmp(&Self::parse_amount(&loc.translate_text(&bv.speed_text)))
                    .unwrap_or(std::cmp::Ordering::Equal),
                6 => loc.translate_text(&av.eta_text).cmp(&loc.translate_text(&bv.eta_text)),
                7 => (av.status as u8).cmp(&(bv.status as u8)),
                8 => {
                    let added = |item: &DownloadItem| chrono::DateTime::parse_from_rfc3339(&item.created_at)
                        .map(|date| date.timestamp()).unwrap_or(0);
                    added(&av).cmp(&added(&bv))
                }
                _ => std::cmp::Ordering::Equal,
            };
            let order = order
                .then_with(|| av.created_at.cmp(&bv.created_at))
                .then_with(|| av.id.cmp(&bv.id));
            if descending { order.reverse() } else { order }
        });
    }

    /// One menu definition shared by the three-dot button and right-click.
    fn row_menu(&self, item: &DownloadItem) -> RowMenuSpec {
        let loc = &self.runtime.localization;
        RowMenuSpec {
            runtime: self.runtime.clone(),
            id: item.id.clone(),
            folder: Self::folder_name(item, &self.runtime.settings.lock().download_folder),
            can_pause: item.status != DownloadStatus::Completed,
            toggle: loc.get(if item.status.is_active() { "row.pause" } else { "row.resume" }),
            open: loc.get("row.openFolder"),
            remove: loc.get("row.remove"),
        }
    }
}

/// Captured, cloneable description of a row's menu, independent of the
/// context that happens to open it (button or right-click).
#[derive(Clone)]
struct RowMenuSpec {
    runtime: AppRuntime,
    id: String,
    folder: String,
    can_pause: bool,
    toggle: String,
    open: String,
    remove: String,
}

impl RowMenuSpec {
    fn apply(self, mut menu: PopupMenu) -> PopupMenu {
        if self.can_pause {
            let id = self.id.clone();
            let runtime = self.runtime.clone();
            menu = menu.item(PopupMenuItem::new(self.toggle).on_click(move |_, _, _| {
                if let Some(item) = runtime.store.find(&id) {
                    if item.lock().status.is_active() { runtime.engine.pause(&id); }
                    else { runtime.engine.resume(&id); }
                }
            }));
        }
        let folder = self.folder.clone();
        menu = menu.item(PopupMenuItem::new(self.open).on_click(move |_, _, _| {
            #[cfg(target_os = "windows")]
            std::process::Command::new("explorer.exe").arg(&folder).spawn().ok();
            #[cfg(not(target_os = "windows"))]
            let _ = &folder;
        }));
        menu = menu.separator();
        let id = self.id.clone();
        let runtime = self.runtime.clone();
        menu.item(PopupMenuItem::new(self.remove).on_click(move |_, _, _| {
            let _ = runtime.engine.tx.send(EngineCommand::Remove(id.clone()));
        }))
    }
}

impl TableDelegate for DownloadsDelegate {
    fn columns_count(&self, _cx: &App) -> usize { self.columns.len() }

    fn rows_count(&self, _cx: &App) -> usize { self.items.len() }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.sort_ix = col_ix;
        self.sort_desc = match sort {
            ColumnSort::Descending => true,
            ColumnSort::Ascending => false,
            // Text columns start A→Z; numbers and dates start largest first.
            ColumnSort::Default => !matches!(col_ix, 1 | 2 | 7),
        };
        self.apply_sort();
        cx.notify();
    }

    /// Double-clicking a column's resize handle fits it to its widest cell.
    fn fit_column(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Option<Pixels> {
        let key = self.columns.get(col_ix)?.key.to_string();
        let font_size = cx.theme().font_size;
        let color = cx.theme().foreground;
        let mut widest = px(0.);
        let mut measure = |text: &str| {
            let run = TextRun {
                len: text.len(),
                font: Font::default(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(text.into(), font_size, &[run], None);
            widest = widest.max(line.width);
        };
        measure(&self.columns[col_ix].name);
        for row in 0..self.items.len() {
            measure(&self.cell_text(row, &key));
        }
        Some(widest + px(16.))
    }

    fn render_tr(&mut self, row_ix: usize, _window: &mut Window, cx: &mut Context<TableState<Self>>) -> Stateful<Div> {
        let item = self.snapshot(row_ix);
        let id = item.as_ref().map(|i| i.id.clone()).unwrap_or_default();
        let selected = item.map(|i| i.selected).unwrap_or(false);
        // DataTable owns row hover styling; only selection is ours to add.
        div().id(format!("wrench-row-{}", id))
            .when(selected, |this| this.bg(cx.theme().table_active))
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        if let Some(item) = self.snapshot(row_ix) {
            self.row_menu(&item).apply(menu)
        } else {
            menu
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        self.columns.get(col_ix).map(|column| self.cell_text(row_ix, &column.key).into())
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(snapshot) = self.snapshot(row_ix) else { return div().into_any_element() };
        let key = self.columns[col_ix].key.to_string();
        let id = snapshot.id.clone();
        let cell: AnyElement = match key.as_str() {
            "select" => Checkbox::new(format!("select-{}", id)).checked(snapshot.selected)
                .on_change(cx.listener({
                    let store = self.runtime.store.clone();
                    let id = id.clone();
                    move |_, selected: &bool, _, cx| {
                        if let Some(item) = store.find(&id) { item.lock().selected = *selected; }
                        cx.notify();
                    }
                }))
                .into_any_element(),
            "name" => Label::new(Self::file_name(&snapshot)).truncate()
                .id(format!("title-{}", id)).into_any_element(),
            "folder" => {
                let folder = self.runtime.settings.lock().download_folder.clone();
                Label::new(Self::folder_label(&snapshot, &folder)).text_sm()
                    .id(format!("folder-{}", id)).into_any_element()
            }
            "size" => Label::new(&snapshot.size_text).text_sm().whitespace_nowrap()
                .id(format!("size-{}", id)).into_any_element(),
            "progress" => {
                let percent = format!("{:.0}%", snapshot.progress);
                // Reserve the percentage label and cell padding, then let the
                // bar take the rest of the current (resizable) column width.
                let column_width = self.widths.lock().get(col_ix).copied()
                    .unwrap_or(self.columns[col_ix].width);
                let reserved = self.text_width(&percent, window, cx) + px(24.);
                let bar_width = (column_width - reserved).max(px(24.));
                div().flex_row_dir(cx).items_center().gap_2()
                    .child(Progress::new(format!("progress-{}", id))
                        .value(snapshot.progress as f32).w(bar_width))
                    .child(Label::new(percent).text_xs()
                        .text_color(theme.muted_foreground).id(format!("percent-{}", id)))
                    .into_any_element()
            }
            "speed" => Label::new(self.runtime.localization.translate_text(&snapshot.speed_text))
                .text_sm().id(format!("speed-{}", id)).into_any_element(),
            "eta" => Label::new(self.runtime.localization.translate_text(&snapshot.eta_text))
                .text_sm().text_color(theme.muted_foreground)
                .id(format!("eta-{}", id)).into_any_element(),
            "status" => Label::new(if snapshot.status == DownloadStatus::Completed {
                self.runtime.localization.get("download.completed")
            } else {
                self.runtime.localization.translate_text(&snapshot.status_text)
            }).text_sm().truncate().id(format!("status-{}", id)).into_any_element(),
            "added" => Label::new(Self::added_label(&snapshot)).text_sm().whitespace_nowrap()
                .text_color(theme.muted_foreground).id(format!("added-{}", id)).into_any_element(),
            "actions" => {
                let mut actions = div().flex_row_dir(cx).items_center().justify_flex_end().gap_1();
                if snapshot.status != DownloadStatus::Completed {
                    actions = actions.child(
                        Button::new(format!("toggle-{}", id)).label(snapshot.action_glyph().to_string())
                            .ghost().text_color(theme.foreground)
                            .on_click(cx.listener({
                                let runtime = self.runtime.clone();
                                let id = id.clone();
                                move |_, _, _, _| {
                                    if let Some(item) = runtime.store.find(&id) {
                                        if item.lock().status.is_active() { runtime.engine.pause(&id); }
                                        else { runtime.engine.resume(&id); }
                                    }
                                }
                            }))
                    );
                }
                actions.child(
                    Button::new(format!("row-menu-{}", id))
                        .icon(IconName::Ellipsis)
                        .tooltip(self.runtime.localization.get("row.more"))
                        .dropdown_menu({
                            let spec = self.row_menu(&snapshot);
                            move |menu, _, _| spec.clone().apply(menu)
                        })
                ).into_any_element()
            }
            _ => div().into_any_element(),
        };
        cell
    }
}

impl AppView {
    fn render_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.settings_dirty {
            let folder = self.settings_draft.download_folder.clone();
            self.settings_folder.update(cx, |s, cx| s.set_value(folder, window, cx));
            self.sync_number_inputs(window, cx);
            self.settings_dirty = false;
        }
        let theme = cx.theme().clone();
        let tab = self.settings_tab;
        let mut content = div().flex().flex_col().flex_1().gap_3().p_4();
        match tab {
            // 0: Behavior (general) -> 1: Downloads -> 2: Appearance -> 3: Browser integration
            0 => {
                content = content
                    .child(self.toggle(&self.tr("settings.closeToTray"), self.settings_draft.close_to_tray,
                        |v, this| this.settings_draft.close_to_tray = v, cx))
                    .child(self.toggle(&self.tr("settings.showCompleteDialog"), self.settings_draft.show_complete_dialog,
                        |v, this| this.settings_draft.show_complete_dialog = v, cx))
                    .child(self.toggle(&self.tr("settings.playSound"), self.settings_draft.play_sound_on_complete,
                        |v, this| this.settings_draft.play_sound_on_complete = v, cx))
                    .child(self.toggle(&self.tr("settings.confirmDeleteFile"), self.settings_draft.confirm_on_delete_file,
                        |v, this| this.settings_draft.confirm_on_delete_file = v, cx))
                    .child(self.toggle(&self.tr("settings.autoResume"), self.settings_draft.auto_resume_interrupted,
                        |v, this| this.settings_draft.auto_resume_interrupted = v, cx));
            }
            1 => {
                content = content
                    .child(Label::new(self.tr("settings.downloadLocation")))
                    .child(Input::new(&self.settings_folder).text_align(TextAlign::Left))
                    .child(self.number_row(self.tr("settings.maximumDownloads"), &self.downloads_input, "", cx))
                    .child(self.number_row(self.tr("settings.parallelFragments"), &self.fragments_input, "", cx))
                    .child(self.number_row(self.tr("settings.maximumRate"), &self.rate_input, "KB/s", cx))
                    .child(self.number_row(self.tr("settings.autoRetry"), &self.retry_input, "", cx))
                    .child(self.choices(&self.tr("settings.defaultQuality"), &["best", "2160p", "1440p", "1080p", "720p", "480p", "360p"],
                        &self.settings_draft.default_quality.clone(), |v, this| this.settings_draft.default_quality = v.to_string(), cx))
                    .child(self.toggle(&self.tr("settings.confirmation"), self.settings_draft.show_download_dialog,
                        |v, this| this.settings_draft.show_download_dialog = v, cx))
                    .child(self.toggle(&self.tr("settings.clipboardMonitor"), self.settings_draft.clipboard_monitor_enabled,
                        |v, this| this.settings_draft.clipboard_monitor_enabled = v, cx))
                    .child(self.toggle(&self.tr("settings.organizeDownloads"), self.settings_draft.organize_downloads_by_type,
                        |v, this| this.settings_draft.organize_downloads_by_type = v, cx));
            }
            2 => {
                content = content
                    .child(self.choices_named(&self.tr("settings.themeHeader"), &[
                        ("system".to_string(), self.tr("theme.system")),
                        ("light".to_string(), self.tr("theme.light")),
                        ("dark".to_string(), self.tr("theme.dark")),
                    ], &self.settings_draft.app_theme.clone(),
                        |v, this| this.settings_draft.app_theme = v.to_string(),
                        theme_selected, cx))
                    .child(self.choices_named(&self.tr("settings.languageHeader"), &[
                        ("en".to_string(), self.tr("language.english")),
                        ("fr".to_string(), self.tr("language.french")),
                        ("ar".to_string(), self.tr("language.arabic")),
                    ], &self.settings_draft.language.clone(),
                        |v, this| this.settings_draft.language = v.to_string(),
                        language_selected, cx));
            }
            _ => {
                content = content
                    .child(Label::new(self.tr("settings.browserHeader")))
                    .child(Label::new(format!("{}{}{}",
                        self.tr("settings.browserStep1Before"), "chrome://extensions",
                        self.tr("settings.browserStep1After"))).text_sm())
                    .child(Label::new(self.tr("settings.browserStep2")).text_sm())
                    .child(Label::new(self.tr("settings.browserStep3")).text_sm())
                    .child(Label::new(self.tr("settings.browserStep4")).text_sm())
                    .child(Button::new("show-extension-folder").label(self.tr("ext.showFolder"))
                        .on_click(cx.listener(|_, _, _, _| {
                            let path = crate::paths::Paths::get().resource("chrome extension");
                            #[cfg(target_os = "windows")] { std::process::Command::new("explorer.exe").arg(path).spawn().ok(); }
                            #[cfg(not(target_os = "windows"))] { let _ = path; }
                        })))
                    .child(Button::new("copy-extension-path").label(self.tr("ext.copyPath"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let path = crate::paths::Paths::get().resource("chrome extension");
                            let text = path.to_string_lossy().into_owned();
                            if let Ok(mut clipboard) = arboard::Clipboard::new() {
                                if clipboard.set_text(&text).is_ok() {
                                    this.status = this.fmt("ext.copiedPath", &[&text]);
                                } else {
                                    this.status = this.tr("ext.copyFailed");
                                }
                            } else {
                                this.status = this.tr("ext.clipboardUnavailable");
                            }
                            cx.notify();
                        })));
            }
        }
        // Categories are a real selectable list on the left; only the content
        // pane changes, so Save/Cancel stay in a stable footer.
        let tabs = [
            self.tr("settings.behaviorTab"),
            self.tr("settings.downloadsTab"),
            self.tr("settings.appearanceTab"),
            self.tr("settings.browsersTab"),
        ];
        let weak = cx.entity().downgrade();
        let mut tab_list = div().flex().flex_col().gap_1();
        for (i, name) in tabs.iter().enumerate() {
            let weak = weak.clone();
            tab_list = tab_list.child(
                ListItem::new(format!("settings-tab-{}", i))
                    .accessibility_label(name.as_str())
                    .selected(i == tab)
                    .on_click(move |_, _, app| {
                        let _ = weak.update(app, |this, cx| {
                            this.settings_tab = i;
                            cx.notify();
                        });
                    })
                    .child(Label::new(name.as_str()).id(format!("settings-tab-label-{}", i))),
            );
        }
        div().absolute().inset_0().flex().items_center().justify_center()
            .bg(gpui::black().alpha(0.55))
            .child(
                div().w(px(760.)).h(px(620.)).rounded_lg().bg(theme.background)
                    .border_1().border_color(theme.border).flex().flex_col()
                    .child(div().px_5().py_3().border_b_1().border_color(theme.border)
                        .child(Label::new(self.tr("settings.title")).text_lg()))
                    .child(div().flex_1().min_h_0().flex_row_dir(cx)
                        .child(div().w(px(200.)).flex().flex_col().gap_1().p_3()
                            .border_e(px(1.), cx).border_color(theme.border)
                            .child(tab_list))
                        .child(content.min_w_0()))
                    .child(div().flex_row_dir(cx).justify_flex_end().gap_2().p_4().border_t_1().border_color(theme.border)
                        .child(Button::new("settings-cancel").label(self.tr("settings.cancel"))
                            .on_click(cx.listener(|this, _, window, cx| this.cancel_settings(window, cx))))
                        .child(Button::new("settings-save").primary().label(self.tr("settings.save"))
                            .on_click(cx.listener(|this, _, window, cx| this.save_settings(window, cx)))))
            )
    }

    /// A labelled numeric field: the value can be typed directly or changed
    /// with the built-in increase/decrease buttons.
    fn number_row(
        &self,
        label: String,
        state: &Entity<InputState>,
        suffix: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let field = NumberInput::new(state).w_full()
            .accessibility_label(label.clone());
        let field = if suffix.is_empty() { field } else {
            field.suffix(Label::new(suffix.to_string()).text_xs()
                .text_color(cx.theme().muted_foreground))
        };
        // A fixed slot keeps every field the same width even with a suffix.
        div().flex_row_dir(cx).items_center().justify_between().gap_3()
            .child(Label::new(label.clone()).text_sm().id(format!("number-label-{}", label)))
            .child(div().w(px(170.)).child(field))
    }

    fn toggle(
        &self,
        label: &str,
        value: bool,
        setter: fn(bool, &mut Self),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Checkbox::new(label.to_string()).label(label.to_string()).checked(value)
            .on_click(cx.listener(move |this, v: &bool, _, cx| { setter(*v, this); cx.notify(); }))
    }

    fn choices(
        &self,
        label: &str,
        options: &'static [&'static str],
        current: &str,
        setter: fn(&str, &mut Self),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut row = div().flex().flex_col().gap_1()
            .child(Label::new(label).text_sm().id(format!("choices-label-{}", label)));
        let mut buttons = div().flex_row_dir(cx).gap_1();
        for option in options {
            let option = *option;
            let selected = option == current;
            buttons = buttons.child(Button::new(format!("{}-{}", label, option)).label(option)
                .when(selected, |b| b.primary())
                .on_click(cx.listener(move |this, _, _, cx| { setter(option, this); cx.notify(); })));
        }
        row = row.child(buttons);
        row
    }

    /// A choice row whose visible labels differ from the stored values, e.g.
    /// native language names ("العربية") mapped to locale codes ("ar").
    fn choices_named(
        &self,
        label: &str,
        options: &[(String, String)],
        current: &str,
        setter: fn(&str, &mut Self),
        on_select: fn(&str, &mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row = div().flex().flex_col().gap_1()
            .child(Label::new(label).text_sm().id(format!("choices-named-label-{}", label)));
        let mut buttons = div().flex_row_dir(cx).gap_1().flex_wrap();
        for (value, display) in options {
            let value = value.clone();
            let display = display.clone();
            let selected = value == current;
            buttons = buttons.child(Button::new(format!("{}-{}", label, value)).label(display)
                .when(selected, |b| b.primary())
                .on_click(cx.listener(move |this, _, window, cx| {
                    setter(&value, this);
                    on_select(&value, this, window, cx);
                    cx.notify();
                })));
        }
        row.child(buttons)
    }

    fn render_about(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        div().absolute().inset_0().flex().items_center().justify_center()
            .bg(gpui::black().alpha(0.55))
            .child(div().w(px(440.)).p_5().rounded_lg().bg(theme.background)
                .border_1().border_color(theme.border).flex().flex_col().gap_2()
                .child(Label::new(self.tr("app.title")).text_lg())
                .child(Label::new(self.fmt("main.version", &["26.4.6 (Rust + GPUI Kit)"])).text_sm())
                .child(Label::new(self.tr("main.aboutDescription")).text_sm())
                .child(div().flex_row_dir(cx).justify_flex_end().pt_3()
                    .child(Button::new("about-close").primary().label(self.tr("common.close"))
                        .on_click(cx.listener(|this, _, _, cx| { this.about_open = false; cx.notify(); })))))
    }

    fn render_torrent_picker(&self, picker: &TorrentPickerState, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let id = picker.id.clone();
        let mut rows = div().flex().flex_col().gap_1().max_h(px(360.));
        for (idx, (path, size, checked)) in picker.files.iter().enumerate() {
            let id2 = id.clone();
            rows = rows.child(Checkbox::new(format!("torrent-file-{}", idx)).label(format!("{} — {}", path, crate::engine::util::human_size(*size)))
                .checked(*checked)
                .on_change(cx.listener(move |this, v: &bool, _, cx| {
                    if let Some(p) = this.torrent_picker.as_mut() { p.files[idx].2 = *v; }
                    let _ = &id2;
                    cx.notify();
                })));
        }
        div().absolute().inset_0().flex().items_center().justify_center()
            .bg(gpui::black().alpha(0.55))
            .child(div().w(px(620.)).p_5().rounded_lg().bg(theme.background)
                .border_1().border_color(theme.border).flex().flex_col().gap_3()
                .child(Label::new(self.tr("torrent.title")).text_lg())
                .child(Label::new(&picker.name).text_sm())
                .child(rows)
                .child(div().flex_row_dir(cx).justify_flex_end().gap_2()
                    .child(Button::new("torrent-cancel").label(self.tr("settings.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| { this.torrent_picker = None; cx.notify(); })))
                    .child(Button::new("torrent-start").primary().label(self.tr("prompt.start"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = this.torrent_picker.take() {
                                let files = p.files.into_iter().filter(|(_, _, s)| *s).map(|(f, _, _)| f).collect();
                                this.runtime.engine.tx.send(EngineCommand::TorrentFiles { id: p.id, files }).ok();
                            }
                            cx.notify();
                        })))))
    }

    fn render_confirm_delete(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        div().absolute().inset_0().flex().items_center().justify_center()
            .bg(gpui::black().alpha(0.55))
            .child(div().w(px(380.)).p_5().rounded_lg().bg(theme.background)
                .border_1().border_color(theme.border).flex().flex_col().gap_3()
                .child(Label::new(self.fmt("dialog.deleteMessage", &["1"])).text_sm())
                .child(div().flex_row_dir(cx).justify_flex_end().gap_2()
                    .child(Button::new("delete-cancel").label(self.tr("settings.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| { this.confirm_delete = None; cx.notify(); })))
                    .child(Button::new("delete-confirm").danger().label(self.tr("common.delete"))
                        .on_click(cx.listener(|this, _, _, cx| { this.confirm_delete = None; cx.notify(); })))))
    }
}
