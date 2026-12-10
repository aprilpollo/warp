mod config;
mod config_edit;
mod keys;

use std::path::PathBuf;

use warp_core::ui::Icon;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warp_editor::editor::NavigationKey;
use warpui::clipboard::ClipboardContent;
use warpui::elements::{
    Align, ClippedScrollStateHandle, ClippedScrollable, ConstrainedBox, Container, CornerRadius,
    CrossAxisAlignment, Element, Empty, Expanded, Fill, Flex, Hoverable, MainAxisAlignment,
    MainAxisSize, MouseStateHandle, ParentElement, Radius, ScrollbarWidth, Shrinkable, Text, Wrap,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::Cursor;
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::{
    AppContext, Entity, FocusContext, SingletonEntity, TypedActionView, View, ViewContext,
    ViewHandle,
};

pub use config::SshHost;

use crate::editor::{
    EditorView, Event as EditorEvent, PropagateAndNoOpNavigationKeys, SingleLineEditorOptions,
    TextOptions,
};
use crate::ui_components::buttons::icon_button;
use crate::ui_components::item_highlight::ItemHighlightState;

const TITLE_FONT_SIZE: f32 = 13.;
const ALIAS_FONT_SIZE: f32 = 14.;
const DETAIL_FONT_SIZE: f32 = 12.;
const ROW_ICON_SIZE: f32 = 16.;
const UNGROUPED_LABEL: &str = "Other";

#[derive(Clone, Debug)]
pub enum SshHostsAction {
    Connect(usize),
    Refresh,
    OpenConfig,
    NewHost,
    EditHost(usize),
    PickKey(usize),
    GenerateKey,
    CopyPublicKey,
    Save,
    Cancel,
    Delete,
}

#[derive(Clone, Debug)]
pub enum SshHostsEvent {
    Connect(SshHost),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormField {
    Alias,
    Hostname,
    User,
    Port,
    IdentityFile,
    Group,
}

impl FormField {
    const ALL: [FormField; 6] = [
        FormField::Alias,
        FormField::Hostname,
        FormField::User,
        FormField::Port,
        FormField::IdentityFile,
        FormField::Group,
    ];

    fn label(self) -> &'static str {
        match self {
            FormField::Alias => "Name",
            FormField::Hostname => "Host",
            FormField::User => "User",
            FormField::Port => "Port",
            FormField::IdentityFile => "Private key",
            FormField::Group => "Group",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            FormField::Alias => "my-server",
            FormField::Hostname => "203.0.113.10 or example.com",
            FormField::User => "ubuntu (optional)",
            FormField::Port => "22",
            FormField::IdentityFile => "~/.ssh/id_ed25519 (optional)",
            FormField::Group => "Production (optional)",
        }
    }

    fn value(self, host: &SshHost) -> String {
        match self {
            FormField::Alias => host.alias.clone(),
            FormField::Hostname => host.hostname.clone().unwrap_or_default(),
            FormField::User => host.user.clone().unwrap_or_default(),
            FormField::Port => host.port.map(|port| port.to_string()).unwrap_or_default(),
            FormField::IdentityFile => host.identity_file.clone().unwrap_or_default(),
            FormField::Group => host.group.clone().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    List,
    /// Adding a host when `original_alias` is `None`, otherwise editing that host.
    Form {
        original_alias: Option<String>,
    },
}

#[derive(Default)]
struct MouseStates {
    add: MouseStateHandle,
    refresh: MouseStateHandle,
    open_config: MouseStateHandle,
    save: MouseStateHandle,
    cancel: MouseStateHandle,
    delete: MouseStateHandle,
    generate_key: MouseStateHandle,
    copy_public_key: MouseStateHandle,
}

struct HostRow {
    host: SshHost,
    mouse_state: MouseStateHandle,
    edit_mouse_state: MouseStateHandle,
}

/// Tool panel that lists, connects to, and edits the hosts in the user's OpenSSH client config.
pub struct SshHostsView {
    ssh_dir: Option<PathBuf>,
    config_exists: bool,
    rows: Vec<HostRow>,
    mode: Mode,
    search_editor: ViewHandle<EditorView>,
    form_editors: Vec<(FormField, ViewHandle<EditorView>)>,
    form_error: Option<String>,
    /// Confirmation shown after a key action succeeds, such as copying a public key.
    form_notice: Option<String>,
    confirm_delete: bool,
    private_keys: Vec<(String, MouseStateHandle)>,
    list_scroll_state: ClippedScrollStateHandle,
    form_scroll_state: ClippedScrollStateHandle,
    mouse_states: MouseStates,
}

impl SshHostsView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let search_editor = Self::create_editor("Search hosts", ctx);
        ctx.subscribe_to_view(&search_editor, |me, _, event, ctx| {
            me.handle_search_editor_event(event, ctx);
        });

        let form_editors = FormField::ALL
            .into_iter()
            .map(|field| {
                let editor = Self::create_editor(field.placeholder(), ctx);
                ctx.subscribe_to_view(&editor, move |me, _, event, ctx| {
                    me.handle_form_editor_event(field, event, ctx);
                });
                (field, editor)
            })
            .collect();

        let mut view = Self {
            ssh_dir: config::default_ssh_dir(),
            config_exists: false,
            rows: Vec::new(),
            mode: Mode::List,
            search_editor,
            form_editors,
            form_error: None,
            form_notice: None,
            confirm_delete: false,
            private_keys: Vec::new(),
            list_scroll_state: Default::default(),
            form_scroll_state: Default::default(),
            mouse_states: Default::default(),
        };
        view.load_hosts();
        view
    }

    fn create_editor(
        placeholder: &'static str,
        ctx: &mut ViewContext<Self>,
    ) -> ViewHandle<EditorView> {
        let font_family = Appearance::as_ref(ctx).ui_font_family();
        ctx.add_typed_action_view(move |ctx| {
            let options = SingleLineEditorOptions {
                text: TextOptions {
                    font_family_override: Some(font_family),
                    ..Default::default()
                },
                propagate_and_no_op_vertical_navigation_keys:
                    PropagateAndNoOpNavigationKeys::Always,
                ..Default::default()
            };
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text(placeholder, ctx);
            editor
        })
    }

    /// Re-reads the SSH config so edits made outside Warp show up.
    pub fn reload(&mut self, ctx: &mut ViewContext<Self>) {
        self.load_hosts();
        ctx.notify();
    }

    fn load_hosts(&mut self) {
        let Some(ssh_dir) = &self.ssh_dir else {
            self.config_exists = false;
            self.rows.clear();
            return;
        };
        self.config_exists = ssh_dir.join("config").is_file();
        self.rows = config::load_hosts(ssh_dir)
            .into_iter()
            .map(|host| HostRow {
                host,
                mouse_state: Default::default(),
                edit_mouse_state: Default::default(),
            })
            .collect();
    }

    fn editor(&self, field: FormField) -> &ViewHandle<EditorView> {
        &self
            .form_editors
            .iter()
            .find(|(f, _)| *f == field)
            .expect("every form field has an editor")
            .1
    }

    /// Indices of rows matching the search query, in config order.
    fn visible_rows(&self, app: &AppContext) -> Vec<usize> {
        let query = self
            .search_editor
            .as_ref(app)
            .buffer_text(app)
            .to_lowercase();
        let query = query.trim();
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                query.is_empty()
                    || [
                        Some(row.host.alias.as_str()),
                        row.host.hostname.as_deref(),
                        row.host.user.as_deref(),
                        row.host.group.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|field| field.to_lowercase().contains(query))
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn open_form(&mut self, host: Option<SshHost>, ctx: &mut ViewContext<Self>) {
        let host = host.unwrap_or_default();
        for (field, editor) in &self.form_editors {
            let value = field.value(&host);
            editor.update(ctx, |editor, ctx| {
                editor.clear_buffer_and_reset_undo_stack(ctx);
                if !value.is_empty() {
                    editor.set_buffer_text(&value, ctx);
                }
            });
        }
        self.mode = Mode::Form {
            original_alias: (!host.alias.is_empty()).then_some(host.alias),
        };
        self.form_error = None;
        self.form_notice = None;
        self.confirm_delete = false;
        self.refresh_private_keys();
        ctx.focus(self.editor(FormField::Alias));
        ctx.notify();
    }

    fn refresh_private_keys(&mut self) {
        self.private_keys = self
            .ssh_dir
            .as_deref()
            .map(config_edit::find_private_keys)
            .unwrap_or_default()
            .into_iter()
            .map(|key| (key, MouseStateHandle::default()))
            .collect();
    }

    fn close_form(&mut self, ctx: &mut ViewContext<Self>) {
        self.mode = Mode::List;
        self.form_error = None;
        self.form_notice = None;
        self.confirm_delete = false;
        ctx.focus(&self.search_editor);
        ctx.notify();
    }

    fn form_value(&self, field: FormField, app: &AppContext) -> Option<String> {
        let text = self.editor(field).as_ref(app).buffer_text(app);
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    fn host_from_form(&self, app: &AppContext) -> Result<SshHost, String> {
        let port = match self.form_value(FormField::Port, app) {
            Some(port) => Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|port| *port > 0)
                    .ok_or("Port must be a number between 1 and 65535")?,
            ),
            None => None,
        };
        Ok(SshHost {
            alias: self.form_value(FormField::Alias, app).unwrap_or_default(),
            hostname: self.form_value(FormField::Hostname, app),
            user: self.form_value(FormField::User, app),
            port,
            identity_file: self.form_value(FormField::IdentityFile, app),
            group: self.form_value(FormField::Group, app),
        })
    }

    fn save(&mut self, ctx: &mut ViewContext<Self>) {
        let Mode::Form { original_alias } = self.mode.clone() else {
            return;
        };
        let Some(ssh_dir) = self.ssh_dir.clone() else {
            self.form_error = Some("Couldn't find your home directory".to_string());
            ctx.notify();
            return;
        };
        let result = self.host_from_form(ctx).and_then(|host| {
            // Hosts from included files aren't visible to the editor, so check them here too.
            let renamed = original_alias.as_deref() != Some(host.alias.as_str());
            if renamed && self.rows.iter().any(|row| row.host.alias == host.alias) {
                return Err(config_edit::EditError::DuplicateAlias(host.alias).to_string());
            }
            config_edit::update_config_file(&ssh_dir, |contents| {
                config_edit::upsert_host(contents, original_alias.as_deref(), &host)
            })
            .map_err(|error| error.to_string())
        });
        match result {
            Ok(()) => {
                self.load_hosts();
                self.close_form(ctx);
            }
            Err(error) => {
                self.form_error = Some(error);
                ctx.notify();
            }
        }
    }

    fn delete(&mut self, ctx: &mut ViewContext<Self>) {
        let Mode::Form {
            original_alias: Some(alias),
        } = self.mode.clone()
        else {
            return;
        };
        if !self.confirm_delete {
            self.confirm_delete = true;
            ctx.notify();
            return;
        }
        let Some(ssh_dir) = self.ssh_dir.clone() else {
            return;
        };
        match config_edit::update_config_file(&ssh_dir, |contents| {
            config_edit::remove_host(contents, &alias)
        }) {
            Ok(()) => {
                self.load_hosts();
                self.close_form(ctx);
            }
            Err(error) => {
                self.form_error = Some(error.to_string());
                self.confirm_delete = false;
                ctx.notify();
            }
        }
    }

    fn show_key_result(&mut self, result: Result<String, String>, ctx: &mut ViewContext<Self>) {
        match result {
            Ok(notice) => {
                self.form_error = None;
                self.form_notice = Some(notice);
            }
            Err(error) => {
                self.form_notice = None;
                self.form_error = Some(error);
            }
        }
        ctx.notify();
    }

    fn copy_public_key(
        &self,
        identity_file: &str,
        ctx: &mut ViewContext<Self>,
    ) -> Result<(), String> {
        let ssh_dir = self
            .ssh_dir
            .as_deref()
            .ok_or("Couldn't find your home directory")?;
        let public_key =
            keys::read_public_key(identity_file, ssh_dir).map_err(|error| error.to_string())?;
        ctx.clipboard()
            .write(ClipboardContent::plain_text(public_key));
        Ok(())
    }

    /// Creates a new key pair for the host in the form, selects it, and copies its public key so
    /// it can be pasted straight into a server's `authorized_keys` or a cloud console.
    fn generate_key(&mut self, ctx: &mut ViewContext<Self>) {
        let Some(ssh_dir) = self.ssh_dir.clone() else {
            self.show_key_result(Err("Couldn't find your home directory".to_string()), ctx);
            return;
        };
        let alias = self.form_value(FormField::Alias, ctx).unwrap_or_default();
        // Cloud consoles such as Google Cloud take the login user from the key comment.
        let comment = self
            .form_value(FormField::User, ctx)
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_else(|| alias.clone());
        let result = keys::generate_key(&ssh_dir, &alias, &comment)
            .map_err(|error| error.to_string())
            .and_then(|identity_file| {
                self.editor(FormField::IdentityFile)
                    .update(ctx, |editor, ctx| editor.set_buffer_text(&identity_file, ctx));
                self.refresh_private_keys();
                self.copy_public_key(&identity_file, ctx)?;
                Ok(format!(
                    "Created {identity_file}. Its public key is copied — paste it into your server or cloud console."
                ))
            });
        self.show_key_result(result, ctx);
    }

    fn handle_search_editor_event(&mut self, event: &EditorEvent, ctx: &mut ViewContext<Self>) {
        match event {
            EditorEvent::Edited(_) => ctx.notify(),
            EditorEvent::Enter => {
                if let Some(index) = self.visible_rows(ctx).first().copied() {
                    ctx.emit(SshHostsEvent::Connect(self.rows[index].host.clone()));
                }
            }
            EditorEvent::Escape => {
                self.search_editor.update(ctx, |editor, ctx| {
                    editor.clear_buffer_and_reset_undo_stack(ctx);
                });
                ctx.notify();
            }
            _ => {}
        }
    }

    fn handle_form_editor_event(
        &mut self,
        field: FormField,
        event: &EditorEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        let position = FormField::ALL.iter().position(|f| *f == field).unwrap_or(0);
        let count = FormField::ALL.len();
        match event {
            EditorEvent::Navigate(NavigationKey::Tab) => {
                ctx.focus(self.editor(FormField::ALL[(position + 1) % count]));
            }
            EditorEvent::Navigate(NavigationKey::ShiftTab) => {
                ctx.focus(self.editor(FormField::ALL[(position + count - 1) % count]));
            }
            EditorEvent::Enter => self.save(ctx),
            EditorEvent::Escape => self.close_form(ctx),
            // The notice stays: generating a key fills in the key field, which also lands here.
            EditorEvent::Edited(_) if self.form_error.take().is_some() => ctx.notify(),
            _ => {}
        }
    }

    fn render_icon_button(
        appearance: &Appearance,
        icon: Icon,
        tooltip: &'static str,
        mouse_state: MouseStateHandle,
        action: SshHostsAction,
    ) -> Box<dyn Element> {
        let tooltip = appearance
            .ui_builder()
            .tool_tip(tooltip.to_string())
            .build()
            .finish();
        icon_button(appearance, icon, false, mouse_state)
            .with_tooltip(move || tooltip)
            .build()
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(action.clone());
            })
            .with_cursor(Cursor::PointingHand)
            .finish()
    }

    fn render_title_row(
        appearance: &Appearance,
        title: &'static str,
        buttons: Vec<Box<dyn Element>>,
    ) -> Box<dyn Element> {
        let theme = appearance.theme();
        let title = Text::new_inline(title, appearance.ui_font_family(), TITLE_FONT_SIZE)
            .with_color(internal_colors::text_main(theme, theme.background()))
            .with_style(Properties::default().weight(Weight::Semibold))
            .finish();
        Container::new(
            Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(Shrinkable::new(1., title).finish())
                .with_child(
                    Flex::row()
                        .with_cross_axis_alignment(CrossAxisAlignment::Center)
                        .with_spacing(2.)
                        .with_main_axis_size(MainAxisSize::Min)
                        .with_children(buttons)
                        .finish(),
                )
                .finish(),
        )
        .with_padding_left(10.)
        .with_padding_right(6.)
        .with_padding_bottom(4.)
        .finish()
    }

    fn render_list_header(&self, appearance: &Appearance) -> Box<dyn Element> {
        let mut buttons = vec![
            Self::render_icon_button(
                appearance,
                Icon::Plus,
                "Add host",
                self.mouse_states.add.clone(),
                SshHostsAction::NewHost,
            ),
            Self::render_icon_button(
                appearance,
                Icon::Refresh,
                "Reload ~/.ssh/config",
                self.mouse_states.refresh.clone(),
                SshHostsAction::Refresh,
            ),
        ];
        if self.config_exists {
            buttons.push(Self::render_icon_button(
                appearance,
                Icon::LinkExternal,
                "Open ~/.ssh/config",
                self.mouse_states.open_config.clone(),
                SshHostsAction::OpenConfig,
            ));
        }
        Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(Self::render_title_row(appearance, "SSH hosts", buttons))
            .with_child(
                Container::new(
                    appearance
                        .ui_builder()
                        .text_input(self.search_editor.clone())
                        .build()
                        .finish(),
                )
                .with_horizontal_padding(8.)
                .with_padding_bottom(6.)
                .finish(),
            )
            .finish()
    }

    fn render_group_header(label: String, appearance: &Appearance) -> Box<dyn Element> {
        let theme = appearance.theme();
        Container::new(
            Text::new_inline(label, appearance.ui_font_family(), DETAIL_FONT_SIZE)
                .with_color(internal_colors::text_sub(theme, theme.background()))
                .with_style(Properties::default().weight(Weight::Semibold))
                .finish(),
        )
        .with_padding_left(8.)
        .with_padding_top(8.)
        .with_padding_bottom(2.)
        .finish()
    }

    fn render_row(index: usize, row: &HostRow, appearance: &Appearance) -> Box<dyn Element> {
        let host = row.host.clone();
        let edit_mouse_state = row.edit_mouse_state.clone();
        Hoverable::new(row.mouse_state.clone(), move |mouse_state| {
            let highlight = ItemHighlightState::new(false, mouse_state);
            let theme = appearance.theme();
            let color = highlight.text_and_icon_color(appearance);

            let mut labels = Flex::column()
                .with_main_axis_size(MainAxisSize::Min)
                .with_child(
                    Text::new_inline(
                        host.alias.clone(),
                        appearance.ui_font_family(),
                        ALIAS_FONT_SIZE,
                    )
                    .with_color(color)
                    .with_style(Properties::default().weight(Weight::Medium))
                    .finish(),
                );
            if let Some(summary) = host.connection_summary() {
                labels.add_child(
                    Text::new_inline(summary, appearance.ui_font_family(), DETAIL_FONT_SIZE)
                        .with_color(internal_colors::text_disabled(theme, theme.background()))
                        .finish(),
                );
            }

            let icon = ConstrainedBox::new(Icon::Globe.to_warpui_icon(color.into()).finish())
                .with_width(ROW_ICON_SIZE)
                .with_height(ROW_ICON_SIZE)
                .finish();

            let mut content = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(Container::new(icon).with_margin_right(8.).finish())
                .with_child(Expanded::new(1., labels.finish()).finish());
            content.add_child(Self::render_icon_button(
                appearance,
                Icon::Pencil,
                "Edit host",
                edit_mouse_state.clone(),
                SshHostsAction::EditHost(index),
            ));

            let mut container = Container::new(content.finish())
                .with_vertical_padding(5.)
                .with_horizontal_padding(8.);
            if let Some(background) = highlight.background_color(appearance) {
                container = container.with_background(background);
            }
            if let Some(corner_radius) = highlight.corner_radius() {
                container = container.with_corner_radius(corner_radius);
            }
            container.finish()
        })
        .with_defer_events_to_children()
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(SshHostsAction::Connect(index));
        })
        .with_cursor(Cursor::PointingHand)
        .finish()
    }

    fn render_message(message: &'static str, appearance: &Appearance) -> Box<dyn Element> {
        let theme = appearance.theme();
        Align::new(
            Container::new(
                Text::new(message, appearance.ui_font_family(), DETAIL_FONT_SIZE)
                    .with_color(internal_colors::text_sub(theme, theme.background()))
                    .finish(),
            )
            .with_uniform_padding(24.)
            .finish(),
        )
        .finish()
    }

    fn render_list(&self, appearance: &Appearance, app: &AppContext) -> Box<dyn Element> {
        let theme = appearance.theme();
        let visible = self.visible_rows(app);
        let body = if self.rows.is_empty() {
            Self::render_message(
                "No SSH hosts yet.\nClick + to add one, or add Host entries to ~/.ssh/config.",
                appearance,
            )
        } else if visible.is_empty() {
            Self::render_message("No hosts match your search.", appearance)
        } else {
            let mut groups: Vec<&str> = visible
                .iter()
                .filter_map(|&i| self.rows[i].host.group.as_deref())
                .collect();
            groups.sort_by_key(|group| group.to_lowercase());
            groups.dedup();

            let mut column = Flex::column()
                .with_main_axis_size(MainAxisSize::Min)
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
            for group in &groups {
                column.add_child(Self::render_group_header(group.to_string(), appearance));
                for &i in visible
                    .iter()
                    .filter(|&&i| self.rows[i].host.group.as_deref() == Some(group))
                {
                    column.add_child(Self::render_row(i, &self.rows[i], appearance));
                }
            }
            let ungrouped: Vec<usize> = visible
                .iter()
                .copied()
                .filter(|&i| self.rows[i].host.group.is_none())
                .collect();
            if !groups.is_empty() && !ungrouped.is_empty() {
                column.add_child(Self::render_group_header(
                    UNGROUPED_LABEL.to_string(),
                    appearance,
                ));
            }
            for i in ungrouped {
                column.add_child(Self::render_row(i, &self.rows[i], appearance));
            }

            ClippedScrollable::vertical(
                self.list_scroll_state.clone(),
                Container::new(column.finish())
                    .with_horizontal_padding(4.)
                    .finish(),
                ScrollbarWidth::Auto,
                theme.disabled_text_color(theme.background()).into(),
                theme.main_text_color(theme.background()).into(),
                Fill::None,
            )
            .finish()
        };

        Flex::column()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(self.render_list_header(appearance))
            .with_child(Shrinkable::new(1., body).finish())
            .finish()
    }

    fn render_key_chips(&self, appearance: &Appearance) -> Option<Box<dyn Element>> {
        if self.private_keys.is_empty() {
            return None;
        }
        let theme = appearance.theme();
        let chips: Vec<Box<dyn Element>> = self
            .private_keys
            .iter()
            .enumerate()
            .map(|(index, (key, mouse_state))| {
                let label = key.trim_start_matches("~/.ssh/").to_string();
                Hoverable::new(mouse_state.clone(), move |state| {
                    let background = if state.is_hovered() {
                        internal_colors::fg_overlay_3(theme)
                    } else {
                        internal_colors::fg_overlay_1(theme)
                    };
                    Container::new(
                        Text::new_inline(
                            label.clone(),
                            appearance.ui_font_family(),
                            DETAIL_FONT_SIZE,
                        )
                        .with_color(internal_colors::text_main(theme, theme.background()))
                        .finish(),
                    )
                    .with_horizontal_padding(6.)
                    .with_vertical_padding(2.)
                    .with_background(background)
                    .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
                    .finish()
                })
                .on_click(move |ctx, _, _| {
                    ctx.dispatch_typed_action(SshHostsAction::PickKey(index));
                })
                .with_cursor(Cursor::PointingHand)
                .finish()
            })
            .collect();
        Some(
            Container::new(
                Wrap::row()
                    .with_spacing(4.)
                    .with_run_spacing(4.)
                    .with_children(chips)
                    .finish(),
            )
            .with_margin_top(4.)
            .finish(),
        )
    }

    fn render_key_actions(&self, appearance: &Appearance) -> Box<dyn Element> {
        let style = UiComponentStyles {
            font_size: Some(DETAIL_FONT_SIZE),
            padding: Some(Coords::uniform(2.).left(0.).right(0.)),
            ..Default::default()
        };
        let link = |label: &str, mouse_state: MouseStateHandle, action: SshHostsAction| {
            appearance
                .ui_builder()
                .button(ButtonVariant::Link, mouse_state)
                .with_text_label(label.to_string())
                .with_style(style)
                .build()
                .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
                .finish()
        };
        Container::new(
            Wrap::row()
                .with_spacing(12.)
                .with_run_spacing(2.)
                .with_child(link(
                    "Generate new key",
                    self.mouse_states.generate_key.clone(),
                    SshHostsAction::GenerateKey,
                ))
                .with_child(link(
                    "Copy public key",
                    self.mouse_states.copy_public_key.clone(),
                    SshHostsAction::CopyPublicKey,
                ))
                .finish(),
        )
        .with_margin_top(4.)
        .finish()
    }

    fn render_form(
        &self,
        original_alias: Option<&str>,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let theme = appearance.theme();
        let title = if original_alias.is_some() {
            "Edit host"
        } else {
            "New host"
        };

        let mut fields = Flex::column()
            .with_main_axis_size(MainAxisSize::Min)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        for (field, editor) in &self.form_editors {
            let mut field_column = Flex::column()
                .with_main_axis_size(MainAxisSize::Min)
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                .with_child(
                    Container::new(
                        Text::new_inline(
                            field.label(),
                            appearance.ui_font_family(),
                            DETAIL_FONT_SIZE,
                        )
                        .with_color(internal_colors::text_sub(theme, theme.background()))
                        .finish(),
                    )
                    .with_margin_bottom(4.)
                    .finish(),
                )
                .with_child(
                    appearance
                        .ui_builder()
                        .text_input(editor.clone())
                        .build()
                        .finish(),
                );
            if *field == FormField::IdentityFile {
                if let Some(chips) = self.render_key_chips(appearance) {
                    field_column.add_child(chips);
                }
                field_column.add_child(self.render_key_actions(appearance));
            }
            fields.add_child(
                Container::new(field_column.finish())
                    .with_margin_bottom(10.)
                    .finish(),
            );
        }

        if let Some(notice) = &self.form_notice {
            fields.add_child(
                Container::new(
                    Text::new(
                        notice.clone(),
                        appearance.ui_font_family(),
                        DETAIL_FONT_SIZE,
                    )
                    .with_color(internal_colors::text_sub(theme, theme.background()))
                    .finish(),
                )
                .with_margin_bottom(10.)
                .finish(),
            );
        }

        if let Some(error) = &self.form_error {
            fields.add_child(
                Container::new(
                    Text::new(error.clone(), appearance.ui_font_family(), DETAIL_FONT_SIZE)
                        .with_color(theme.ui_error_color())
                        .finish(),
                )
                .with_margin_bottom(10.)
                .finish(),
            );
        }

        let button_style = UiComponentStyles {
            font_size: Some(13.),
            padding: Some(Coords::uniform(6.).left(10.).right(10.)),
            ..Default::default()
        };
        let mut buttons = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(8.);
        if original_alias.is_some() {
            let label = if self.confirm_delete {
                "Confirm"
            } else {
                "Delete"
            };
            buttons.add_child(
                appearance
                    .ui_builder()
                    .button(ButtonVariant::Error, self.mouse_states.delete.clone())
                    .with_text_label(label.to_string())
                    .with_style(button_style)
                    .build()
                    .on_click(|ctx, _, _| ctx.dispatch_typed_action(SshHostsAction::Delete))
                    .finish(),
            );
        }
        buttons.add_child(Expanded::new(1., Empty::new().finish()).finish());
        buttons.add_child(
            appearance
                .ui_builder()
                .button(ButtonVariant::Secondary, self.mouse_states.cancel.clone())
                .with_text_label("Cancel".to_string())
                .with_style(button_style)
                .build()
                .on_click(|ctx, _, _| ctx.dispatch_typed_action(SshHostsAction::Cancel))
                .finish(),
        );
        buttons.add_child(
            appearance
                .ui_builder()
                .button(ButtonVariant::Accent, self.mouse_states.save.clone())
                .with_text_label("Save".to_string())
                .with_style(button_style)
                .build()
                .on_click(|ctx, _, _| ctx.dispatch_typed_action(SshHostsAction::Save))
                .finish(),
        );
        fields.add_child(buttons.finish());

        Flex::column()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(Self::render_title_row(appearance, title, Vec::new()))
            .with_child(
                Shrinkable::new(
                    1.,
                    ClippedScrollable::vertical(
                        self.form_scroll_state.clone(),
                        Container::new(fields.finish())
                            .with_horizontal_padding(10.)
                            .with_padding_top(4.)
                            .with_padding_bottom(10.)
                            .finish(),
                        ScrollbarWidth::Auto,
                        theme.disabled_text_color(theme.background()).into(),
                        theme.main_text_color(theme.background()).into(),
                        Fill::None,
                    )
                    .finish(),
                )
                .finish(),
            )
            .finish()
    }
}

impl Entity for SshHostsView {
    type Event = SshHostsEvent;
}

impl TypedActionView for SshHostsView {
    type Action = SshHostsAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            SshHostsAction::Connect(index) => {
                if let Some(row) = self.rows.get(*index) {
                    ctx.emit(SshHostsEvent::Connect(row.host.clone()));
                }
            }
            SshHostsAction::Refresh => self.reload(ctx),
            SshHostsAction::OpenConfig => {
                if let Some(ssh_dir) = &self.ssh_dir {
                    ctx.open_file_path(&ssh_dir.join("config"));
                }
            }
            SshHostsAction::NewHost => self.open_form(None, ctx),
            SshHostsAction::EditHost(index) => {
                if let Some(row) = self.rows.get(*index) {
                    let host = row.host.clone();
                    self.open_form(Some(host), ctx);
                }
            }
            SshHostsAction::PickKey(index) => {
                if let Some((key, _)) = self.private_keys.get(*index) {
                    let key = key.clone();
                    self.editor(FormField::IdentityFile)
                        .update(ctx, |editor, ctx| editor.set_buffer_text(&key, ctx));
                }
            }
            SshHostsAction::GenerateKey => self.generate_key(ctx),
            SshHostsAction::CopyPublicKey => {
                let result = match self.form_value(FormField::IdentityFile, ctx) {
                    Some(identity_file) => self
                        .copy_public_key(&identity_file, ctx)
                        .map(|()| format!("Copied the public key for {identity_file}.")),
                    None => Err("Choose or generate a private key first.".to_string()),
                };
                self.show_key_result(result, ctx);
            }
            SshHostsAction::Save => self.save(ctx),
            SshHostsAction::Cancel => self.close_form(ctx),
            SshHostsAction::Delete => self.delete(ctx),
        }
    }
}

impl View for SshHostsView {
    fn ui_name() -> &'static str {
        "SshHostsView"
    }

    fn on_focus(&mut self, focus_ctx: &FocusContext, ctx: &mut ViewContext<Self>) {
        if focus_ctx.is_self_focused() {
            match &self.mode {
                Mode::List => ctx.focus(&self.search_editor),
                Mode::Form { .. } => ctx.focus(self.editor(FormField::Alias)),
            }
        }
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        match &self.mode {
            Mode::List => self.render_list(appearance, app),
            Mode::Form { original_alias } => {
                self.render_form(original_alias.as_deref(), appearance)
            }
        }
    }
}
