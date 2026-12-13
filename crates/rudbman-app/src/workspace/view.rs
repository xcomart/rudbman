//! View.

use super::*;

impl Workspace {
    /// Feeds one drag report from `strip` into [`Workspace::tab_drop`],
    /// notifying when the bar moved.
    ///
    /// `strip` names the strip reporting — a pane id for a pane's strip, and
    /// [`CONNECTION_STRIP_TAG`] for the connection strip — and `index` the
    /// insertion gap the pointer is over, or `None` once it has left the
    /// strip. The bookkeeping is [`TabDropState::drag_over`]'s; what is
    /// rudbman's is the verdict on the source: a pane never bars a connection
    /// drag and the connection strip never bars a pane one.
    pub(super) fn drag_over_tab(
        &mut self,
        strip: u64,
        dragged: DraggedTab,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let accepted = if strip == CONNECTION_STRIP_TAG {
            dragged.source == CONNECTION_STRIP_TAG
        } else {
            self.work_area()
                .is_some_and(|area| area.panes.contains(PaneId::from_u64(dragged.source)))
        };
        if self.tab_drop.drag_over(strip, index, accepted) {
            cx.notify();
        }
    }

    /// Takes down the drop bar, if one is up.
    ///
    /// A drag canceled with a release outside any drop target never reaches a
    /// drop handler, so the root's own release clears whatever is left; a
    /// drop already took it, which makes this a no-op.
    pub(super) fn clear_tab_drop(&mut self, cx: &mut Context<Self>) {
        if self.tab_drop.clear() {
            cx.notify();
        }
    }
}

/// Renders one pane's tab strip.
///
/// The same widget as the connection strip at the top of the window, minus the
/// "+": a pane's tabs are opened from the explorer and the query commands, so a
/// "new tab" button here would have nothing to open. The dropdown listing the
/// pane's tabs, the bar along the strip once they overflow it and bringing the
/// active tab into view are all the widget's own.
///
/// Every tab of the strip belongs to the connection whose tab is on top — the
/// work area is that connection's — so the dots all carry one color, the one
/// the explorer marks that connection's root with. That is the point of keeping
/// them: with several connections open, a glance at a pane says which database
/// its panels are about without reading the strip above the window.
pub(super) fn render_tab_strip(
    id: PaneId,
    pane: &Pane,
    chrome: &PaneChrome,
    cx: &mut Context<Workspace>,
) -> TabBar {
    let this = cx.entity();
    let tabs: Vec<TabItem> = pane
        .items()
        .iter()
        .map(|item| {
            let title = chrome
                .tab_names
                .get(&item.entity_id())
                .map(|name| SharedString::from(name.clone()))
                .unwrap_or_else(|| item.title(cx));
            // Stable while the tab lives: an index id would name a different
            // tab after every reorder, shuffling whatever gpui keeps per
            // element — including the drag the reorder itself started.
            let mut tab = TabItem::new(("pane-tab", item.entity_id()), title);
            if item.unsaved(cx) {
                tab = tab.mark(icons::UNSAVED, ts!("query.unsaved"));
            }
            match chrome.colors.get(&item.connection(cx)) {
                Some(color) => tab.dot(*color),
                None => tab,
            }
        })
        .collect();

    TabBar::new(("pane-tabs", id.as_u64()))
        .tabs(tabs)
        .active(pane.active_index())
        .scroll_handle(pane.scroll_handle())
        .menu_icon(icons::TAB_LIST)
        // The second slot is never read: this strip carries no "+". The close
        // button reuses the right-click menu's own row, as the connection
        // strip's does, with the chord the row shows.
        .tooltips(
            ts!("tab.tip_pane_list"),
            "",
            match CLOSE_TAB_SHORTCUT {
                Some((_, label)) => {
                    SharedString::from(format!("{} ({label})", ts!("context.close_tab")))
                }
                None => ts!("context.close_tab"),
            },
        )
        .drag_source(id.as_u64())
        .drop_indicator(chrome.drop.indicator(id.as_u64()))
        .on_drag_over({
            let this = this.clone();
            move |dragged, index, _window, cx| {
                this.update(cx, |workspace, cx| {
                    workspace.drag_over_tab(id.as_u64(), dragged, index, cx);
                });
            }
        })
        .on_reorder({
            let this = this.clone();
            move |dragged, to, window, cx| {
                this.update(cx, |workspace, cx| {
                    // `to` is already the gap the bar stood in: the bar only
                    // has to come down.
                    workspace.tab_drop.clear();
                    workspace.move_tab(
                        PaneId::from_u64(dragged.source),
                        dragged.index,
                        id,
                        to,
                        window,
                        cx,
                    );
                    // The bar is already taken, but a refused move notifies
                    // nothing — the strip still has to lose the bar it drew.
                    cx.notify();
                });
            }
        })
        .on_select({
            let this = this.clone();
            move |index, window, cx| {
                this.update(cx, |workspace, cx| {
                    workspace.activate_tab(id, index, window, cx);
                });
            }
        })
        .on_close({
            let this = this.clone();
            move |index, window, cx| {
                this.update(cx, |workspace, cx| {
                    workspace.close_tab(id, index, window, cx);
                });
            }
        })
        // Only over a tab. The empty stretch of a strip is where a title bar
        // gesture would otherwise be — on Linux a right-click there is the
        // window menu — and the widget answers for tabs alone for exactly that
        // reason.
        .on_context_menu(move |index, position, _window, cx| {
            this.update(cx, |workspace, cx| {
                workspace.open_context_menu(
                    ContextTarget::PaneTab { pane: id, index },
                    position,
                    cx,
                );
            });
        })
}

/// The gpui axis a pane tree's own [`Axis`] stands for.
///
/// The tree's axis is the shell's, an enum of its own so that a saved layout
/// does not depend on a gpui type; the splitter wants gpui's. Two names for
/// one idea, and this is the one line that says so.
pub(super) fn gpui_axis(axis: Axis) -> gpui::Axis {
    match axis {
        Axis::Horizontal => gpui::Axis::Horizontal,
        Axis::Vertical => gpui::Axis::Vertical,
    }
}

/// Renders one node of a pane tree.
///
/// A split becomes a [`rugpui::Splitter`] along its axis, given the ratio the
/// tree holds and writing the dragged one back through
/// [`Workspace::move_split`]. Nothing about the layout is this function's
/// business any more: the widget owns the two flex bases, the grab band over
/// the seam and the guards on the number.
///
/// When `frame` is set — the work area holds more than one pane — every leaf is
/// framed with a hairline, accent colored on the active one. The frames double
/// as the divider between neighbors, which is why there is no separate divider
/// element: a third hairline squeezed between two of them would only thicken the
/// seam. Every pane is framed, not just the active one, so that moving the
/// marker recolors a frame without shifting the layout by a pixel. It is a
/// border rather than a fill because a translucent window allows only one tinted
/// fill per pixel and the body already owns it. They are also why every
/// splitter here is `seamless`: a split only exists where there is more than
/// one pane, so the two frames meeting on the divider have already drawn the
/// line, and the widget's own would be a third hairline on the same seam.
pub(super) fn render_pane(
    node: &PaneNode<Pane>,
    chrome: &PaneChrome,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    match node {
        PaneNode::Leaf { id, payload } => {
            let id = *id;
            let this = cx.entity();
            let theme = &chrome.theme;
            let border = if id == chrome.active {
                theme.accent
            } else {
                theme.border
            };
            let body = match payload.active() {
                Some(PaneItem::TableDetail(panel)) => {
                    rugpui::cached_view(panel.clone()).into_any_element()
                }
                Some(PaneItem::Query { pane, .. }) => {
                    rugpui::cached_view(pane.clone()).into_any_element()
                }
                Some(PaneItem::Erd(panel)) => rugpui::cached_view(panel.clone()).into_any_element(),
                Some(PaneItem::TableData(panel)) => {
                    rugpui::cached_view(panel.clone()).into_any_element()
                }
                Some(PaneItem::TableStruct(panel)) => {
                    rugpui::cached_view(panel.clone()).into_any_element()
                }
                Some(PaneItem::QueryBuilder { pane, .. }) => {
                    rugpui::cached_view(pane.clone()).into_any_element()
                }
                // A work area belongs to a connection, so a pane inside one is
                // empty because nothing that would fill it has been opened yet
                // — never because there is nothing to connect to.
                None => render_placeholder(theme, cx),
            };
            div()
                .id(("pane", id.as_u64()))
                .capture_any_mouse_down(cx.listener(move |workspace, _, _, cx| {
                    if workspace.mark_pane(id) {
                        cx.notify();
                    }
                }))
                // A tab dropped on the body lands after the last one. Drops
                // on a tab or on the strip's empty stretch stop at those
                // targets first, so this answers for the body alone.
                .on_drop::<DraggedTab>({
                    let this = this.clone();
                    move |dragged, window, cx| {
                        this.update(cx, |workspace, cx| {
                            let at = workspace.tab_drop.resolve(id.as_u64(), usize::MAX);
                            workspace.move_tab(
                                PaneId::from_u64(dragged.source),
                                dragged.index,
                                id,
                                at,
                                window,
                                cx,
                            );
                            // The bar is already taken, but a refused move
                            // notifies nothing — the strip still has to lose
                            // the bar it drew.
                            cx.notify();
                        });
                    }
                })
                .flex()
                .flex_col()
                .size_full()
                .min_w_0()
                .min_h_0()
                .when(chrome.frame, |pane| pane.border_1().border_color(border))
                // No strip over an empty pane: a bar with nothing in it would
                // be a band of chrome saying nothing over the very words that
                // explain what the pane is for.
                .children((!payload.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_none()
                        .w_full()
                        .child(render_tab_strip(id, payload, chrome, cx))
                }))
                .child(div().flex().flex_1().min_w_0().min_h_0().child(body))
                .into_any_element()
        }
        PaneNode::Split {
            id,
            axis,
            ratio,
            first,
            second,
        } => {
            let id = *id;
            // Both children are rendered up front because each one needs `cx`
            // for the splitters further down the tree, and a closure holding it
            // could not then be called twice.
            let first = render_pane(first, chrome, cx);
            let second = render_pane(second, chrome, cx);
            // A [`SplitId`] is unique within the tree and only one work area is
            // on screen at a time, which is what the splitter asks of an id:
            // nesting makes every enclosing divider hear an inner one's drag,
            // and the id is how each of them tells its own gesture apart.
            Splitter::new(("split", id.as_u64()), gpui_axis(*axis))
                .ratio(*ratio)
                .seamless()
                .first(first)
                .second(second)
                .on_change(cx.processor(move |workspace, ratio, _window, cx| {
                    workspace.move_split(id, ratio, cx);
                }))
                .into_any_element()
        }
    }
}

/// Renders the empty state of a pane with no tabs.
///
/// The wording is the opposite of the welcome screen's, and the difference
/// matters: here the connection is live and the pane is empty because nothing
/// has been opened into it yet, so the words point at the explorer beside it
/// rather than at the connection dialog. One wording for both states would have
/// a live tab sitting above the words "no connections".
///
/// Text only, and no button. There is nothing here a single command would do —
/// what fills a pane is whatever the user picks out of the tree — whereas the
/// window with no connection at all has exactly one next step and
/// [`Workspace::render_welcome`] offers it as a button.
///
/// It paints no fill of its own. The work area behind it already carries the
/// tinted fill for these pixels, and a second one here would compose back to
/// opaque; see [`app_settings::window_tint`].
pub(super) fn render_placeholder(theme: &Theme, cx: &App) -> AnyElement {
    let (title, hint) = (ts!("empty.connected_title"), ts!("empty.connected_hint"));
    div()
        .flex()
        .flex_col()
        .flex_grow_1()
        .min_w_0()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(
            div()
                .text_size(rugpui::scaled(18., cx))
                .text_color(theme.text)
                .child(title),
        )
        .child(
            div()
                .text_size(rugpui::TextSize::Body.size(cx))
                .text_color(theme.text_muted)
                .child(hint),
        )
        .into_any_element()
}

/// A box that keeps `content` in the middle while it fits, and lets it be
/// scrolled from the top once it does not.
///
/// `justify_center` does the first half and ruins the second. With more content
/// than room, a centered column hangs off both ends of its box, and scrolling
/// only ever reaches what lies past the *end* of one — so the head of the column
/// goes off the top edge and stays there, unreachable. Automatic margins share
/// out whatever room is spare, which centers the column exactly as `justify_center`
/// would, and collapse to nothing when there is none, which leaves the column at
/// the top with all of it below the fold and so all of it reachable.
///
/// Three boxes. The outermost is what the overlay bar hangs off, because the
/// scrolling box cannot hold it — its children are what scroll away underneath
/// it — and it is what the caller styles. Inside it is the box that scrolls,
/// and inside that the one carrying the margins and the breathing room that
/// keeps either end of the scroll off the edge.
pub(super) fn centered_scroll(
    id: &'static str,
    scroll: &ScrollHandle,
    bar: Scrollbar,
    theme: &Theme,
    content: impl IntoElement,
) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_grow_1()
        .min_h_0()
        .child(
            div()
                .id(id)
                .track_scroll(scroll)
                .flex()
                .flex_col()
                .flex_grow_1()
                .min_h_0()
                .items_center()
                .overflow_y_scroll()
                .restrict_scroll_to_axis()
                .child(
                    // `flex_none` so that a column taller than the box overflows
                    // it — and is scrolled to — rather than being squeezed into
                    // it, which is what a flex item does by default.
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .items_center()
                        .my_auto()
                        .py(px(SCROLL_MARGIN))
                        .child(content),
                ),
        )
        .children(bar.render(theme))
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme(cx);
        // The one place the interface font size is read: everything below
        // inherits it unless it sets a size of its own, which is what makes the
        // setting — and the settings dialog's live preview of it — visible.
        let ui_font_size = app_settings::effective(cx).ui_font_size;
        self.watch_scroll(cx);
        let toolbar = self.render_toolbar(window, cx);
        let body = self.render_body(cx);
        let status_bar = self.render_status_bar(cx);
        let about = self
            .about
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.about.clone()));
        let connect = self
            .connect
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.connect.clone()));
        let settings = self
            .settings
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.settings.clone()));
        let extract = self
            .extract
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.extract.clone()));
        let transfer = self
            .transfer
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.transfer.clone()));
        let backup = self
            .backup
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.backup.clone()));
        let restore = self
            .restore
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.restore.clone()));
        let security = self
            .security
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.security.clone()));
        let update = self
            .update
            .read(cx)
            .is_open()
            .then(|| div().absolute().inset_0().child(self.update.clone()));
        let confirm = self.render_confirm(cx);
        let removal = self.render_removal(cx);
        let close_question = self.render_close_question(cx);
        let rename_tab = self.render_rename_tab(cx);
        let history = self.render_history(cx);
        let shortcuts = self.render_shortcuts(cx);
        let context_menu = self.render_context_menu(cx);

        // With client-side decorations the compositor stops drawing the drop
        // shadow along with the frame, so the window has to bring its own: the
        // surface grows a transparent band all round, the content is inset by
        // it, and the shadow is painted into it. The inset keeps
        // `_GTK_FRAME_EXTENTS` in step so the compositor treats the content
        // edge, not the surface edge, as the window, and the input region lets
        // a click in the shadow past the resize grip through to the window
        // underneath. Both are cleared again when the setting switches back to
        // the system title bar on a live window.
        let tiling = client_tiling(window);
        apply_client_inset(window, tiling);

        // No background fill here on purpose. The three bands below — toolbar,
        // body and status bar — cover the window between them, and each paints
        // its own. A fill at this level would sit *under* the translucent body
        // fill and compose back to opaque, which is the mistake that makes
        // `window.background_opacity` and `background_blur` look as though they
        // did nothing at all.
        let content = div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_color(theme.text)
            .text_size(px(ui_font_size))
            // The overlay bars are answered from here rather than from the
            // surfaces they ride: gpui hands a drag move to every listener of
            // that type wherever it sits, and the root is the one element that
            // is always mounted while a drag of one is in flight.
            .on_drag_move::<DraggedThumb>(cx.listener(
                move |workspace, event: &DragMoveEvent<DraggedThumb>, _window, cx| {
                    workspace.drag_scrollbar(event, cx);
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|workspace, _: &MouseUpEvent, _window, cx| {
                    workspace.release_scrollbars(cx);
                    workspace.release_explorer(cx);
                    // A drag canceled outside any drop target never reaches a
                    // drop handler; a drop already took the bar, making this a
                    // no-op.
                    workspace.clear_tab_drop(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|workspace, _: &MouseUpEvent, _window, cx| {
                    workspace.release_scrollbars(cx);
                    workspace.release_explorer(cx);
                    workspace.clear_tab_drop(cx);
                }),
            )
            .on_action(cx.listener(Self::open_app_menu_action))
            .on_action(cx.listener(actions::unless_held(Self::new_connection_action)))
            .on_action(cx.listener(actions::unless_held(Self::open_settings_action)))
            .on_action(cx.listener(actions::unless_held(Self::show_about_action)))
            .on_action(cx.listener(actions::unless_held(Self::check_updates_action)))
            .on_action(cx.listener(actions::unless_held(Self::show_shortcuts_action)))
            .on_action(cx.listener(Self::open_user_guide_action))
            .on_action(cx.listener(actions::unless_held(Self::toggle_explorer_action)))
            .on_action(cx.listener(actions::unless_held(Self::new_query_action)))
            .on_action(cx.listener(actions::unless_held(Self::query_object_action)))
            .on_action(cx.listener(actions::unless_held(Self::open_sql_file_action)))
            .on_action(cx.listener(actions::unless_held(Self::save_sql_file_action)))
            .on_action(cx.listener(actions::unless_held(Self::explain_query_action)))
            .on_action(cx.listener(actions::unless_held(Self::show_query_history_action)))
            .on_action(cx.listener(actions::unless_held(Self::save_sql_file_as_action)))
            .on_action(cx.listener(actions::unless_held(Self::extract_script_action)))
            .on_action(cx.listener(actions::unless_held(Self::transfer_table_action)))
            .on_action(cx.listener(actions::unless_held(Self::backup_schema_action)))
            .on_action(cx.listener(actions::unless_held(Self::restore_schema_action)))
            .on_action(cx.listener(actions::unless_held(Self::manage_users_action)))
            .on_action(cx.listener(actions::unless_held(Self::open_erd_action)))
            .on_action(cx.listener(actions::unless_held(Self::add_to_builder_action)))
            .on_action(cx.listener(actions::unless_held(Self::new_builder_action)))
            .on_action(cx.listener(actions::unless_held(Self::close_pane_action)))
            .on_action(cx.listener(actions::unless_held(Self::focus_next_pane_action)))
            .on_action(cx.listener(actions::unless_held(Self::focus_prev_pane_action)))
            .on_action(cx.listener(actions::unless_held(Self::split_right_action)))
            .on_action(cx.listener(actions::unless_held(Self::split_below_action)))
            .on_action(cx.listener(actions::unless_held(Self::close_tab_action)))
            .on_action(cx.listener(actions::unless_held(Self::next_tab_action)))
            .on_action(cx.listener(actions::unless_held(Self::prev_tab_action)))
            .on_action(cx.listener(actions::unless_held(Self::select_tab_action)))
            .on_action(cx.listener(actions::unless_held(Self::next_connection_action)))
            .on_action(cx.listener(actions::unless_held(Self::prev_connection_action)))
            .on_action(cx.listener(actions::unless_held(Self::next_region_action)))
            .on_action(cx.listener(actions::unless_held(Self::prev_region_action)))
            .on_action(cx.listener(actions::unless_held(Self::reopen_closed_tab_action)))
            .on_action(cx.listener(Self::dismiss_dialog_action))
            .child(toolbar)
            .child(body)
            .child(status_bar)
            .children(about)
            .children(connect)
            .children(settings)
            .children(extract)
            .children(transfer)
            .children(backup)
            .children(restore)
            .children(security)
            .children(update)
            .children(confirm)
            .children(removal)
            .children(rename_tab)
            .children(history)
            .children(shortcuts)
            .children(close_question)
            // Over every other dialog: a quit, or a close of the window, can
            // be asked for with one up.
            .child(self.close_guard.clone())
            // Last: it paints above the dialogs, as its own backdrop already
            // implies, and it takes no room in the column — the element is an
            // empty absolute box whose two halves are anchored to the window.
            .children(context_menu)
            // Toasts over everything, menus included, and clear of the status
            // bar: feedback that belongs to no pane (`Workspace::say_not_live`
            // and the failures behind a command) has to be readable whatever
            // is open.
            .child(
                rugpui_shell::toast_stack()
                    .bottom_inset(rugpui::scaled(STATUS_BAR_HEIGHT, cx) + px(8.)),
            );

        let Some(tiling) = tiling else {
            // A server-decorated window: the compositor frames and shadows it,
            // and the content is the whole surface.
            return content.into_any_element();
        };
        render_client_frame(content, tiling, theme.border, window.is_window_active())
            .into_any_element()
    }
}

impl Workspace {
    /// The shell's own context menu, while one is open.
    ///
    /// One element for four surfaces; which rows it carries is
    /// [`ContextTarget`]. It is rendered from the workspace root rather than
    /// from the surface each menu belongs to because the tab strips and the
    /// welcome rows are built by free functions and `RenderOnce` widgets that
    /// have nowhere to keep the state — and because the root is the one box
    /// every one of those surfaces is inside of.
    pub(super) fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let this = cx.entity();
        let rows = match &menu.target {
            ContextTarget::Explorer(node) => self.explorer_rows(node, cx),
            ContextTarget::Connection(index) => self.connection_rows(*index, cx),
            ContextTarget::PaneTab { pane, index } => self.pane_tab_rows(*pane, *index, cx),
            ContextTarget::Profile(id) => self.profile_rows(*id, cx),
            ContextTarget::History(id) => self.history_rows(*id, cx),
        };

        Some(
            rugpui::ContextMenu::new("workspace-context")
                .position(menu.position)
                .highlight_first(menu.by_keyboard)
                .entries(context_menu::entries(rows))
                .on_dismiss(move |_window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.context_menu = None;
                        cx.notify();
                    });
                })
                .into_any_element(),
        )
    }

    /// Renders the toolbar: the application menu button and the tab strip.
    ///
    /// The button is left out on macOS, where [`app_menus`] puts the same
    /// commands in the system menu bar.
    ///
    /// In the custom title bar style this row *is* the title bar. It then marks
    /// itself as the window's drag area, takes over writing the application's
    /// name at its left end, and — off macOS, which keeps its native traffic
    /// lights — grows a set of caption buttons at its right end. Every *control*
    /// inside it occludes, so the drag area only ever answers for the gaps
    /// between them; see [`rugpui::window_controls`]. The name is not a
    /// control and deliberately does not.
    pub(super) fn render_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let custom = draws_own_titlebar(chrome_titlebar(self.titlebar), window);
        let titlebar_active = custom && window.is_window_active();
        let titlebar_text = if titlebar_active {
            theme.text
        } else {
            theme.text_muted
        };
        let menu = (!cfg!(target_os = "macos")).then(|| self.render_app_menu(cx));
        // Built before the row is assembled: both of these borrow the context to
        // register listeners, and the builders below borrow it to read the theme.
        let tab_bar = self.render_tab_bar(cx);

        // One cell for the leading controls, so the menu button shares the
        // toolbar's fill and bottom hairline with the strip.
        let leading = menu.map(|menu| {
            div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .h(rugpui::scaled(TOOLBAR_HEIGHT, cx))
                .px(px(4.))
                .bg(theme.surface)
                .border_b_1()
                .border_color(theme.border)
                .child(menu)
        });

        // Room for the traffic lights AppKit still draws over the transparent
        // title bar. Painted like the leading cell rather than left empty, so
        // the band reads as one strip. Fullscreen hides the buttons, and the
        // gap goes with them.
        let traffic_lights =
            (custom && cfg!(target_os = "macos") && !window.is_fullscreen()).then(|| {
                div()
                    .flex_none()
                    .w(px(TRAFFIC_LIGHT_GAP))
                    .h(rugpui::scaled(TOOLBAR_HEIGHT, cx))
                    .bg(theme.surface)
                    .border_b_1()
                    .border_color(theme.border)
            });

        // The application's own name, which only the custom style has to write:
        // a system title bar already carries it, and drawing it twice would put
        // it in two places at once.
        //
        // Windows and the GTK/KDE captions set an application icon beside the
        // title and macOS does not, so the mark follows that split.
        //
        // Nothing here is interactive, and — unlike every control in this row —
        // nothing here occludes either. The name and the mark are part of the
        // *empty* title bar as far as the window is concerned, so a press on
        // them has to reach the drag area underneath and move the window.
        let title = custom.then(|| {
            // Use the shipped PNG so the title bar preserves the icon's
            // colors on every platform instead of tinting its alpha mask.
            let icon = (!cfg!(target_os = "macos")).then(|| {
                let icon = img(icons::APP_ICON)
                    .size(rugpui::scaled(16., cx))
                    .flex_none();
                if !titlebar_active {
                    div()
                        .size(rugpui::scaled(16., cx))
                        .flex_none()
                        .opacity(0.55)
                        .child(icon)
                        .into_any_element()
                } else {
                    icon.into_any_element()
                }
            });
            div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(rugpui::scaled(TOOLBAR_HEIGHT, cx))
                .px(px(10.))
                .bg(theme.surface)
                .border_b_1()
                .border_color(theme.border)
                // A shade quieter than a tab title, which is the one label in
                // this row that has to be read.
                .text_size(rugpui::TextSize::Sm.size(cx))
                .text_color(titlebar_text)
                .children(icon)
                .child(APP_NAME)
        });

        // The caption buttons the other two platforms have to draw themselves,
        // as the two strips a Linux desktop may ask for; see
        // [`rugpui_shell::chrome::window_control_strips`].
        let (leading_controls, trailing_controls) =
            window_control_strips(&window_control_icons(), custom, window, cx);

        div()
            .id("toolbar")
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .w_full()
            .h(rugpui::scaled(TOOLBAR_HEIGHT, cx))
            .when(custom, |this| {
                // Occluding is load-bearing, not just hygiene: the workspace
                // root tracks focus, and gpui's focus transfer marks every
                // mouse down over it `default_prevented` — which the Windows
                // backend reads as "the app took this press", swallowing the
                // `HTCAPTION` down that would have started the system drag.
                // Cutting the root's hitbox out from under the strip keeps the
                // press unclaimed.
                titlebar_gestures(this.occlude().window_control_area(WindowControlArea::Drag))
            })
            // Ahead of the wordmark, which is where a desktop that asks for
            // left-hand caption buttons expects them: the buttons are the
            // window's, the name is the application's.
            .children(leading_controls)
            .children(traffic_lights)
            .children(title)
            .children(leading)
            .child(div().flex_1().min_w_0().child(tab_bar))
            .children(trailing_controls)
            .into_any_element()
    }

    /// Builds the dropdown menu shown on the platforms without a native one.
    ///
    /// Every row dispatches the action its keyboard shortcut dispatches, so the
    /// menu adds a way in rather than a second implementation — and it is the
    /// one list of every command and its chord that the window has, which is
    /// why the pane and tab commands are on it too and why a chord that only
    /// works from the explorer says so beside it.
    ///
    /// Grouped by what the rows act on, with a rule between groups: the
    /// connections, the query tab and its file, the object selected in the
    /// explorer, the window's layout, and the application. A list of
    /// twenty-odd rows without them reads as one undifferentiated column.
    ///
    /// Every row is grayed exactly when the action behind it would return
    /// without doing anything — the welcome screen has no session, so all but
    /// the connection, settings and about rows arrive muted. Drawn rather than
    /// dropped, for the reason the explorer's menu draws its own: a command that
    /// is missing tells the reader nothing about what the surface can do.
    pub(super) fn render_app_menu(&self, cx: &mut Context<Self>) -> MenuButton {
        let this = cx.entity();
        // The tab on screen, which is what the panes and the file picker open
        // over, and the explorer's selection, which is what the object commands
        // act on. The selection carries its own connection, so each of those is
        // gated on *that* session rather than on the active one.
        let live = self.has_live_connection();
        let relation = self.explorer.read(cx).selected_relation(cx);
        let scope = self.explorer.read(cx).selected_scope(cx);
        let relation_live = relation
            .as_ref()
            .is_some_and(|target| self.session_of(target.connection).is_some());
        let scope_live = scope
            .as_ref()
            .is_some_and(|(connection, _)| self.session_of(*connection).is_some());
        // A builder holds only its own connection's tables, so the target has to
        // belong to the tab in front as well as to a live session.
        let addable = relation_live
            && self.active_connection().map(|open| open.id)
                == relation.as_ref().map(|target| target.connection);
        let query = self.active_query().is_some();
        let securable = self
            .active_connection()
            .is_some_and(|open| self.keeps_principals(open.id));
        let (tabs, panes, reopenable) = self.work_area().map_or((0, 0, false), |area| {
            (
                area.panes
                    .get(area.active())
                    .map_or(0, |pane| pane.items().len()),
                area.panes.leaf_count(),
                !area.closed.is_empty(),
            )
        });
        let row = |label: SharedString, action: Box<dyn gpui::Action>| {
            MenuEntry::new(label)
                .on_activate(move |window, cx| window.dispatch_action(action.boxed_clone(), cx))
        };
        let chord = |key: &str| format!("{SHORTCUT_MODIFIER}+{key}");
        let pane_chord = |key: &str| format!("{PANE_SHORTCUT_LABEL}+{key}");
        // The two chords bound in the explorer's key context only: in the SQL
        // editor the same keys run a statement and move the caret.
        let in_explorer = |key: &str| ts!("menu.in_explorer", shortcut = chord(key));
        let save_as = match SAVE_AS_SHORTCUT {
            Some((_, label)) => {
                row(ts!("menu.save_sql_file_as"), Box::new(SaveSqlFileAs)).shortcut(label)
            }
            None => row(ts!("menu.save_sql_file_as"), Box::new(SaveSqlFileAs)),
        };
        let close_tab = match CLOSE_TAB_SHORTCUT {
            Some((_, label)) => row(ts!("context.close_tab"), Box::new(CloseTab)).shortcut(label),
            None => row(ts!("context.close_tab"), Box::new(CloseTab)),
        };
        let entries = vec![
            row(ts!("menu.new_connection"), Box::new(NewConnection)).shortcut(chord("N")),
            MenuEntry::separator(),
            row(ts!("menu.new_query"), Box::new(NewQuery))
                .shortcut(chord("T"))
                .disabled(!live),
            row(ts!("menu.open_sql_file"), Box::new(OpenSqlFile))
                .shortcut(chord("O"))
                .disabled(!live),
            // Not gated on the session: saving writes the editor's text, which
            // a pane whose connection has gone still holds.
            row(ts!("menu.save_sql_file"), Box::new(SaveSqlFile))
                .shortcut(chord("S"))
                .disabled(!query),
            save_as.disabled(!query),
            close_tab.disabled(tabs == 0),
            row(ts!("context.reopen_tab"), Box::new(ReopenClosedTab))
                .shortcut(chord("Shift+T"))
                .disabled(!(live && reopenable)),
            row(ts!("context.explain"), Box::new(ExplainQuery))
                .shortcut(crate::query::EXPLAIN_KEY)
                .disabled(!(live && query)),
            row(ts!("menu.query_history"), Box::new(ShowQueryHistory))
                .shortcut(chord("Shift+H"))
                .disabled(self.connections.is_empty()),
            MenuEntry::separator(),
            row(ts!("menu.query_object"), Box::new(QueryObject))
                .shortcut(in_explorer("Enter"))
                .disabled(!(live && relation.is_some())),
            row(ts!("menu.erd"), Box::new(OpenErd))
                .shortcut(in_explorer("E"))
                .disabled(!scope_live),
            row(ts!("menu.extract_script"), Box::new(ExtractScript)).disabled(!relation_live),
            row(ts!("menu.transfer_table"), Box::new(TransferTable)).disabled(!relation_live),
            row(ts!("menu.backup_schema"), Box::new(BackupSchema)).disabled(!scope_live),
            row(ts!("menu.restore_schema"), Box::new(RestoreSchema)).disabled(!scope_live),
            row(ts!("menu.users_roles"), Box::new(ManageUsers)).disabled(!securable),
            row(ts!("menu.new_builder"), Box::new(NewBuilder)).disabled(!live),
            row(ts!("menu.add_to_builder"), Box::new(AddToBuilder)).disabled(!addable),
            MenuEntry::separator(),
            row(ts!("menu.toggle_explorer"), Box::new(ToggleExplorer))
                .shortcut(chord("B"))
                .disabled(self.connections.is_empty()),
            row(ts!("context.split_right"), Box::new(SplitRight))
                .shortcut(pane_chord("Shift+D"))
                .disabled(!live),
            row(ts!("context.split_below"), Box::new(SplitBelow))
                .shortcut(pane_chord("Shift+S"))
                .disabled(!live),
            row(ts!("context.close_pane"), Box::new(ClosePane))
                .shortcut(pane_chord("W"))
                .disabled(panes < 2),
            row(ts!("menu.next_pane"), Box::new(FocusNextPane))
                .shortcut(pane_chord("]"))
                .disabled(panes < 2),
            row(ts!("menu.prev_pane"), Box::new(FocusPrevPane))
                .shortcut(pane_chord("["))
                .disabled(panes < 2),
            MenuEntry::separator(),
            row(ts!("menu.settings"), Box::new(OpenSettings)).shortcut(chord(",")),
            // Next to About, where a Help menu would put it and where users of
            // every other desktop application look for it.
            row(ts!("menu.check_updates"), Box::new(CheckUpdates)),
            row(ts!("menu.shortcuts"), Box::new(ShowShortcuts)),
            row(ts!("menu.user_guide"), Box::new(OpenUserGuide)),
            row(ts!("menu.about"), Box::new(ShowAbout)),
            MenuEntry::separator(),
            row(ts!("menu.quit"), Box::new(Quit)).shortcut(chord("Q")),
        ];

        MenuButton::new("app-menu")
            .tooltip(ts!("menu.tip_menu"))
            // A tab stop, so the menu is a keyboard's way in as well as
            // `F10`'s; Enter, Space or Down open it on its first row.
            .tab_index(0)
            .open(self.menu_open)
            .highlight_first(self.menu_by_keyboard)
            .entries(entries)
            .on_open_change(move |open, _window, cx| {
                this.update(cx, |workspace, cx| workspace.set_menu_open(open, cx));
            })
    }

    /// Renders the tab strip: one tab per open connection.
    ///
    /// The title is the profile's name and the dot is where the session has got
    /// to, so a tab that is still connecting, one that is live and one whose
    /// tunnel died are told apart without opening any of them.
    ///
    /// Selecting a tab is the window's one mode switch: it swaps the whole work
    /// area below and the explorer's root along with it.
    pub(super) fn render_tab_bar(&self, cx: &mut Context<Self>) -> TabBar {
        let this = cx.entity();
        let tabs: Vec<TabItem> = self
            .connections
            .iter()
            .map(|connection| {
                let title = if connection.profile.name.trim().is_empty() {
                    ts!("connect.unnamed")
                } else {
                    SharedString::from(connection.profile.name.clone())
                };
                // Stable while the tab lives: an index id would name a
                // different tab after every reorder, shuffling whatever gpui
                // keeps per element — including the drag the reorder itself
                // started.
                let tab = TabItem::new(("connection", connection.id.0), title)
                    .status(connection.state.tab_status());
                // The same dot a file with unsaved changes wears, for a
                // transaction with uncommitted ones: both are work that has not
                // been made to stick, and either is lost by closing the tab.
                match &connection.state {
                    ConnectionState::Open(connected) if connected.handle().has_uncommitted() => {
                        tab.mark(icons::UNSAVED, ts!("statusbar.uncommitted"))
                    }
                    _ => tab,
                }
            })
            .collect();

        TabBar::new("connection-tabs")
            .tabs(tabs)
            .active(self.active_connection)
            .drag_source(CONNECTION_STRIP_TAG)
            .drop_indicator(self.tab_drop.indicator(CONNECTION_STRIP_TAG))
            .on_drag_over({
                let this = this.clone();
                move |dragged, index, _window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.drag_over_tab(CONNECTION_STRIP_TAG, dragged, index, cx);
                    });
                }
            })
            .on_reorder({
                let this = this.clone();
                move |dragged, to, _window, cx| {
                    this.update(cx, |workspace, cx| {
                        // A pane tab dropped here is not a connection: the
                        // bar never shows for it, and the move refuses it.
                        if dragged.source != CONNECTION_STRIP_TAG {
                            workspace.clear_tab_drop(cx);
                            return;
                        }
                        workspace.tab_drop.clear();
                        workspace.move_connection(dragged.index, to, cx);
                        // The bar is already taken, but a refused move
                        // notifies nothing — the strip still has to lose the
                        // bar it drew.
                        cx.notify();
                    });
                }
            })
            .on_select({
                let this = this.clone();
                move |index, window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.select_connection(index, window, cx);
                    });
                }
            })
            .on_close({
                let this = this.clone();
                move |index, window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.close_connection(index, window, cx)
                    });
                }
            })
            .on_context_menu({
                let this = this.clone();
                move |index, position, _window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.open_context_menu(ContextTarget::Connection(index), position, cx);
                    });
                }
            })
            .menu_icon(icons::TAB_LIST)
            .new_icon(icons::NEW_TAB)
            // The close button reuses the tab menu's own row: it is the same
            // command, worded the same way, and neither takes an ellipsis.
            .tooltips(
                ts!("tab.tip_list"),
                ts!(
                    "tab.tip_manage",
                    shortcut = format!("{SHORTCUT_MODIFIER}+N")
                ),
                ts!("tab.close"),
            )
            .on_new(|window, cx| window.dispatch_action(Box::new(NewConnection), cx))
    }

    /// Renders the work area: the sidebar, and the active connection's panes.
    ///
    /// With no connection open there is no work area to draw, so the empty state
    /// stands in for the whole of it — the same words a pane with no tabs shows,
    /// in the wording that says there is nothing to connect to.
    pub(super) fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let work = self.work_area().map(|area| {
            let chrome = PaneChrome {
                tab_names: area.tab_names.clone(),
                active: area.active(),
                // A lone pane with nothing beside it needs no frame: there is
                // only one thing on screen, so nothing has to be said about
                // which one is active.
                frame: area.panes.leaf_count() > 1,
                theme: theme.clone(),
                colors: self
                    .connections
                    .iter()
                    .filter_map(|open| {
                        let color = rugpui::parse_hex(open.profile.color.as_deref()?)?;
                        Some((open.id, color))
                    })
                    .collect(),
                drop: self.tab_drop,
            };
            (area.panes.root(), chrome)
        });

        // The sidebar and, inside its own trailing edge, the handle that resizes
        // it — both left out entirely when the panel is hidden, because a
        // zero-width flex child would still take the divider's hit area with it.
        //
        // The handle is a child of the sidebar rather than a sibling of it
        // because [`rugpui::ResizeHandle`] is an absolutely positioned band and
        // so has to be measured against a `relative` box. Inside the sidebar it
        // covers the sidebar's own last six pixels, which is exactly where the
        // negative-margin sibling this replaced sat: the grab area straddles the
        // seam over the panel's own border rather than pushing the work area
        // across. Last child, so it wins the hit test against whatever the
        // explorer has drawn under it — and the widget brings the accent bar
        // that fades in under the pointer, the same one the pane tree's
        // [`rugpui::Splitter`] dividers show, so the two resize gestures of one
        // window not only feel alike but look alike.
        let sidebar = self.explorer_showing().then(|| {
            div()
                .flex()
                .relative()
                .flex_none()
                .w(px(self.explorer_width))
                .min_h_0()
                .child(rugpui::cached_view(self.explorer.clone()))
                .child(
                    ResizeHandle::new("explorer-divider", gpui::Axis::Horizontal, DraggedExplorer)
                        .at_end()
                        .thickness(px(SPLIT_HANDLE)),
                )
        });

        // The row paints no fill of its own. Its children tile it, and each of
        // them tints its own share: the explorer's surface under the sidebar, the
        // background below over the work area. Side by side rather than stacked
        // is exactly what [`app_settings::window_tint`] requires, and it is what
        // lets the blur behind the window carry on under the sidebar too.
        div()
            .flex()
            .flex_row()
            .flex_grow_1()
            .min_w_0()
            .min_h_0()
            // Measured against this box rather than tracked as a delta, exactly
            // as a split divider is: the width follows the pointer however far
            // the gesture wandered.
            .on_drag_move::<DraggedExplorer>(cx.listener(
                |workspace, event: &DragMoveEvent<DraggedExplorer>, _window, cx| {
                    workspace.drag_explorer(event, cx);
                },
            ))
            .children(sidebar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    // Everything the row is not already covering with the
                    // sidebar's own fill, and so the one fill over these pixels;
                    // see [`app_settings::window_tint`].
                    .bg(app_settings::window_tint(theme.background, cx))
                    .child(match work {
                        Some((root, chrome)) => {
                            // A tab that is not open says why, in the room the
                            // panes would have — or, while it still shows the
                            // tabs its dead session left, in a band above them.
                            let empty = self.work_area().is_some_and(|area| {
                                area.panes.leaves().iter().all(|(_, pane)| pane.is_empty())
                            });
                            match self.render_connection_card(!empty, cx) {
                                Some(card) if empty => card,
                                Some(band) => div()
                                    .flex()
                                    .flex_col()
                                    .size_full()
                                    .min_w_0()
                                    .min_h_0()
                                    .child(band)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h_0()
                                            .child(render_pane(root, &chrome, cx)),
                                    )
                                    .into_any_element(),
                                None => render_pane(root, &chrome, cx),
                            }
                        }
                        None => self.render_welcome(&theme, cx),
                    }),
            )
            .into_any_element()
    }

    /// What the work area says about a connection tab that is not open:
    /// connecting, failed, or ended. `None` for an open one.
    ///
    /// The status bar's one cell is where this used to be said, cut off at the
    /// width of the window and with nothing to do about it; the empty pane
    /// under it meanwhile said "pick a table in the explorer" as though the
    /// connection were live. So the card says it in full — the whole message,
    /// the hint the connection dialog's "Test" gives for the same failure —
    /// and carries what to do next: try again in the same tab, fix the
    /// profile, trust a bastion's new host key, or copy the message for
    /// someone who can help. While an attempt runs it says so and offers to
    /// stop waiting.
    ///
    /// `band` draws it as a strip over the tabs a dead session left behind
    /// rather than as a card in the middle of an empty area.
    pub(super) fn render_connection_card(
        &self,
        band: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.active_connection()?;
        let index = self.active_connection;
        let theme = theme(cx);
        let name = closing::connection_title(&open.profile).to_string();
        let this = cx.entity();
        let (title, message, hint, host_key) = match &open.state {
            ConnectionState::Open(_) => return None,
            ConnectionState::Connecting { .. } => {
                let seconds = app_settings::current(cx).login_timeout_s;
                (
                    ts!("connect.card_connecting", name = name),
                    None,
                    (seconds > 0).then(|| ts!("connect.card_connecting_hint", seconds = seconds)),
                    None,
                )
            }
            ConnectionState::Failed(failure) => (
                ts!("connect.card_failed", name = name),
                Some(failure.message.clone()),
                failure.hint.clone(),
                failure.host_key.clone(),
            ),
            ConnectionState::Dead(reason) => (
                ts!("connect.card_dead", name = name),
                Some(reason.clone()),
                None,
                None,
            ),
        };
        let connecting = matches!(open.state, ConnectionState::Connecting { .. });
        let profile = open.profile.id;

        let mut buttons: Vec<AnyElement> = Vec::new();
        if connecting {
            let this = this.clone();
            buttons.push(
                Button::new("connection-card-cancel", ts!("common.cancel"))
                    .variant(ButtonVariant::Secondary)
                    .compact()
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |workspace, cx| workspace.cancel_connect(index, cx));
                    })
                    .into_any_element(),
            );
        } else {
            if host_key.is_some() {
                let this = this.clone();
                buttons.push(
                    Button::new("connection-card-trust", ts!("connect.trust_and_reconnect"))
                        .variant(ButtonVariant::Primary)
                        .compact()
                        .on_click(move |_, window, cx| {
                            this.update(cx, |workspace, cx| {
                                workspace.trust_and_reconnect(index, window, cx)
                            });
                        })
                        .into_any_element(),
                );
            }
            let reconnect = this.clone();
            buttons.push(
                Button::new("connection-card-reconnect", ts!("connect.reconnect"))
                    .variant(if host_key.is_some() {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Primary
                    })
                    .compact()
                    .on_click(move |_, window, cx| {
                        reconnect
                            .update(cx, |workspace, cx| workspace.reconnect(index, window, cx));
                    })
                    .into_any_element(),
            );
            let edit = this.clone();
            buttons.push(
                Button::new("connection-card-edit", ts!("connect.edit_connection"))
                    .variant(ButtonVariant::Secondary)
                    .compact()
                    .on_click(move |_, window, cx| {
                        edit.update(cx, |workspace, cx| {
                            workspace.edit_profile(profile, window, cx)
                        });
                    })
                    .into_any_element(),
            );
            if let Some(message) = message.clone() {
                buttons.push(
                    Button::new("connection-card-copy", ts!("context.copy_message"))
                        .variant(ButtonVariant::Secondary)
                        .compact()
                        .on_click(move |_, _window, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                message.to_string(),
                            ));
                        })
                        .into_any_element(),
                );
            }
        }

        let question = host_key.map(|offer| {
            div()
                .text_size(rugpui::TextSize::Sm.size(cx))
                .text_color(theme.text)
                .child(ts!(
                    "connect.host_key_question",
                    host = offer.host.clone(),
                    algorithm = offer.algorithm.clone(),
                    fingerprint = offer.fingerprint.clone()
                ))
        });
        let text = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .text_size(if band {
                        rugpui::TextSize::Body.size(cx)
                    } else {
                        rugpui::scaled(16., cx)
                    })
                    .text_color(theme.text)
                    .child(title),
            )
            .children(message.map(|message| {
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(
                        div()
                            .id("connection-card-message")
                            .track_scroll(&self.card_scroll)
                            .max_h(rugpui::scaled(if band { 60. } else { 220. }, cx))
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .text_size(rugpui::TextSize::Sm.size(cx))
                            .text_color(theme.danger)
                            .child(message),
                    )
                    .with_scrollbar("connection-card-scrollbar", &self.card_scroll)
            }))
            // The hints are the connection dialog's, written to follow its
            // "could not connect: …" — so an arrow, not a sentence, leads in.
            .children(hint.map(|hint| {
                div()
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!("→ {hint}")))
            }))
            .children(question);
        let row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .children(buttons);

        Some(if band {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .flex_none()
                .items_center()
                .gap(px(12.))
                .px(px(12.))
                .py(px(8.))
                .bg(theme.surface)
                .border_b_1()
                .border_color(theme.border)
                .child(div().flex_1().min_w_0().child(text))
                .child(row)
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .size_full()
                .items_center()
                .justify_center()
                .p(px(24.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .max_w(rugpui::scaled(560., cx))
                        .child(text)
                        .child(row),
                )
                .into_any_element()
        })
    }

    /// Renders the welcome screen: what the window is, with nothing open.
    ///
    /// The first screen of a first run, and the one a user comes back to every
    /// time they close their last tab, so it carries the two things there are to
    /// do from here rather than describing them: the button that makes a
    /// connection, and the connections already saved. A row of that list opens
    /// straight away — see [`Workspace::open_profile`] — which is what makes the
    /// list a way in rather than a reminder that the dialog exists.
    ///
    /// Laid out the way logman lays out its own empty state, deliberately —
    /// the two are the same author's tools and greet an empty window the same
    /// way: the application's name over one line of hint, then a fixed-width
    /// column carrying the button and, under its own small heading, the saved
    /// list. The column sits centered while it fits and scrolls from the top
    /// once it does not — [`centered_scroll`] says why those are one
    /// arrangement — under the same overlay bar the tab strip wears.
    ///
    /// It paints no fill of its own. The work area behind it already carries the
    /// tinted fill for these pixels, and a second one here would compose back
    /// to opaque; see [`app_settings::window_tint`].
    pub(super) fn render_welcome(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        let profiles = self.profiles.connections();
        let rows = profile_rows(
            profiles,
            None,
            theme,
            {
                let this = this.clone();
                move |id, window, cx| {
                    this.update(cx, |workspace, cx| workspace.open_profile(id, window, cx));
                }
            },
            Some(std::rc::Rc::new(
                move |id, position, by_keyboard, _window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.open_context_menu(ContextTarget::Profile(id), position, cx);
                        workspace.context_by_keyboard(by_keyboard);
                    });
                },
            )),
            None,
            cx,
        );

        // A first run has nothing saved and no habit of the chord yet, so the
        // line under the name says what a connection is for; once something is
        // saved it carries the shortcut that skips the button instead.
        let hint = if profiles.is_empty() {
            ts!("empty.hint")
        } else {
            ts!("welcome.hint", shortcut = format!("{SHORTCUT_MODIFIER}+N"))
        };

        let saved = (!rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .w(rugpui::scaled(WELCOME_WIDTH, cx))
                .child(
                    div()
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(theme.text_muted)
                        .child(ts!("welcome.saved")),
                )
                .child(div().flex().flex_col().gap(px(1.)).children(rows))
        });

        let bar = self.hovering_scrollbar(SCROLLBARS[0].0, Surface::Welcome, cx);

        let content = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .text_size(rugpui::scaled(30., cx))
                    .text_color(theme.text)
                    .child(APP_NAME),
            )
            .child(
                div()
                    .text_size(rugpui::TextSize::Body.size(cx))
                    .text_color(theme.text_muted)
                    .child(hint),
            )
            .child(
                div()
                    .w(rugpui::scaled(WELCOME_WIDTH, cx))
                    .debug_selector(|| WELCOME_NEW_SELECTOR.to_string())
                    .child(
                        Button::new("welcome-new", ts!("welcome.new_connection"))
                            .variant(ButtonVariant::Primary)
                            .full_width(true)
                            .tab_index(WELCOME_NEW_TAB)
                            // The same action the menu row, the tab strip's
                            // plus and Ctrl+N dispatch: one command, however
                            // it is reached.
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(NewConnection), cx);
                            }),
                    ),
            )
            .children(saved);

        centered_scroll(WELCOME_STATE, &self.welcome_scroll, bar, theme, content).into_any_element()
    }

    /// Writes the sidebar's width into the settings global.
    ///
    /// Called when the drag ends; [`app_settings::save`] takes it to disk with
    /// everything else when the last window closes.
    pub(super) fn release_explorer(&mut self, cx: &mut Context<Self>) {
        let mut settings = app_settings::current(cx);
        if (settings.explorer_width - self.explorer_width).abs() > f32::EPSILON {
            settings.explorer_width = self.explorer_width;
            app_settings::replace(settings, cx);
        }
    }

    /// Writes the ratio a divider has been dragged to into the pane tree.
    ///
    /// [`rugpui::Splitter`] has already clamped it and already ruled out a
    /// `NaN`, so there is nothing left to check: the number arrives ready to
    /// store.
    pub(super) fn move_split(&mut self, split: SplitId, ratio: f32, cx: &mut Context<Self>) {
        if self
            .work_area_mut()
            .is_some_and(|area| area.panes.set_ratio(split, ratio))
        {
            cx.notify();
        }
    }

    /// One surface's scroll offset and the state of the bar over it.
    pub(super) fn surface(&mut self, surface: Surface) -> (&ScrollHandle, &mut ScrollbarState) {
        match surface {
            Surface::Welcome => (&self.welcome_scroll, &mut self.welcome_scrollbar),
        }
    }

    /// The same pair, for the paths that only read.
    pub(super) fn surface_ref(&self, surface: Surface) -> (&ScrollHandle, &ScrollbarState) {
        match surface {
            Surface::Welcome => (&self.welcome_scroll, &self.welcome_scrollbar),
        }
    }

    /// One surface's overlay scroll indicator, as it stands.
    ///
    /// Rebuilt on demand rather than kept, because everything it is made of —
    /// the surface's box, how far it overflows, where it sits — is measured
    /// afresh by gpui on every layout pass.
    pub(super) fn scrollbar(&self, id: &'static str, surface: Surface) -> Scrollbar {
        let (handle, state) = self.surface_ref(surface);
        Scrollbar::for_handle(id, surface.axis(), handle).fade(state.fade())
    }

    /// The same bar, listening for the pointer reaching the edge it rides.
    ///
    /// Only the bars that are drawn need it: the ones the drag path builds are
    /// there to be measured, and never reach an element tree.
    pub(super) fn hovering_scrollbar(
        &self,
        id: &'static str,
        surface: Surface,
        cx: &mut Context<Self>,
    ) -> Scrollbar {
        self.scrollbar(id, surface).on_hover(cx.listener(
            move |workspace, hovered: &bool, _window, cx| {
                workspace.hover_scrollbar(surface, *hovered, cx);
            },
        ))
    }

    /// Puts each surface's bar up whenever that surface has moved, and starts
    /// the clock that takes it down again.
    ///
    /// Called from `render` because that is where every way of scrolling them
    /// meets: a wheel over the welcome screen, and a drag of its thumb.
    pub(super) fn watch_scroll(&mut self, cx: &mut Context<Self>) {
        for (_, surface) in SCROLLBARS {
            let (handle, state) = self.surface(surface);
            let scrolled = scrolled(handle, surface.axis());
            if let Some(epoch) = state.moved(scrolled) {
                hide_later(epoch, cx, move |workspace| {
                    Some(workspace.surface(surface).1)
                });
            }
        }
    }

    /// Scrolls whichever surface's thumb has been dragged.
    ///
    /// Every element listening for this drag type hears every such drag, so each
    /// bar checks that the one being dragged is its own before answering.
    pub(super) fn drag_scrollbar(
        &mut self,
        event: &DragMoveEvent<DraggedThumb>,
        cx: &mut Context<Self>,
    ) {
        for (id, surface) in SCROLLBARS {
            let Some(progress) = self.scrollbar(id, surface).dragged(event, cx) else {
                continue;
            };

            // Held even when the pointer moved along the other axis and the
            // surface has not budged: the bar has to stay up for as long as it
            // is being held, and a still pointer moves nothing to notice.
            let (handle, state) = self.surface(surface);
            state.hold();
            scroll_to(handle, surface.axis(), progress);
            cx.notify();
            return;
        }
    }

    /// Lets go of whichever thumb was being held, and starts its clock again.
    ///
    /// Every mouse release in the window arrives here; all but the one ending a
    /// drag of a bar find nothing to let go of.
    pub(super) fn release_scrollbars(&mut self, cx: &mut Context<Self>) {
        for (_, surface) in SCROLLBARS {
            if let Some(epoch) = self.surface(surface).1.release() {
                hide_later(epoch, cx, move |workspace| {
                    Some(workspace.surface(surface).1)
                });
                cx.notify();
            }
        }
    }

    /// Puts one surface's bar up while the pointer rests on the edge it rides,
    /// and starts it going the moment the pointer leaves.
    ///
    /// Told which surface rather than asked to work it out: each surface's bar
    /// carries this listener already and knows only its own.
    pub(super) fn hover_scrollbar(
        &mut self,
        surface: Surface,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let state = self.surface(surface).1;
        if hovered {
            if state.hover_enter() {
                cx.notify();
            }
            return;
        }

        let Some(epoch) = state.hover_leave() else {
            return;
        };
        hide_now(self, epoch, cx, move |workspace| {
            Some(workspace.surface(surface).1)
        });
    }

    /// Renders the bottom status bar.
    ///
    /// The layout is the one the architecture document asks for — connection,
    /// transaction state, rows, elapsed time. The first cell names the database
    /// product and version the active session reported, and the second says
    /// what the session is doing; the last two stand empty until there is a
    /// statement behind them, which is M3.
    ///
    /// The second cell is where a failure is written out, which is why it is the
    /// one that shrinks: a driver's refusal is the longest text this row ever
    /// carries.
    ///
    /// The two texts come from [`Workspace::status_cells`], which is separate so
    /// that "the bar says H2 2.3.232" can be asserted without laying out a
    /// window.
    pub(super) fn status_cells(&self) -> (SharedString, SharedString) {
        let Some(connection) = self.active_connection() else {
            return (ts!("statusbar.no_connection"), ts!("statusbar.idle"));
        };
        // The product and its version once the session has answered
        // SESSION_INFO, and the profile's own name until then — a cell that went
        // blank while connecting would read as no connection at all.
        let label = match &connection.state {
            ConnectionState::Open(connected) => connected
                .product()
                .map(SharedString::from)
                .unwrap_or_else(|| SharedString::from(connection.profile.name.clone())),
            _ => SharedString::from(connection.profile.name.clone()),
        };
        let state = match &connection.state {
            ConnectionState::Connecting { .. } => ts!("statusbar.connecting"),
            ConnectionState::Open(_) => ts!("statusbar.connected"),
            ConnectionState::Failed(failure) => {
                ts!("statusbar.failed", error = failure.message.to_string())
            }
            ConnectionState::Dead(reason) => reason.clone(),
        };
        (label, state)
    }

    /// The status bar's transaction cell, and its hover text: present only
    /// while the session on screen holds writes nobody has committed or rolled
    /// back.
    ///
    /// The cell the architecture document's window layout always had a place
    /// for. Under manual commit it is the one thing on screen saying that the
    /// grid applies, structure changes and transfers on this connection will
    /// refuse, and that closing the tab would roll the writes back; the hover
    /// names the query tab they came from, which is where Commit is.
    pub(super) fn transaction_cell(&self) -> Option<(SharedString, SharedString)> {
        let ConnectionState::Open(connected) = &self.active_connection()?.state else {
            return None;
        };
        let handle = connected.handle();
        if !handle.has_uncommitted() {
            return None;
        }
        let tip = match handle.uncommitted_writer() {
            Some(tab) => ts!("statusbar.uncommitted_in", tab = tab),
            None => ts!("statusbar.uncommitted_tip"),
        };
        Some((ts!("statusbar.uncommitted"), tip))
    }

    /// The two right-hand status bar cells — rows and elapsed time — which the
    /// active query pane owns.
    ///
    /// Blank for every other kind of pane, because there is nothing running
    /// behind them to count.
    pub(super) fn query_cells(&self, cx: &App) -> (SharedString, SharedString) {
        self.active_query()
            .map(|pane| pane.read(cx).status_cells())
            .unwrap_or_default()
    }

    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let (connection, state) = self.status_cells();
        let (rows, elapsed) = self.query_cells(cx);
        let transaction = self.transaction_cell();
        let state_color = match self.active_connection().map(|open| &open.state) {
            Some(ConnectionState::Open(_)) => Some(theme.success),
            Some(ConnectionState::Failed(_) | ConnectionState::Dead(_)) => Some(theme.danger),
            _ => None,
        };

        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .h(rugpui::scaled(STATUS_BAR_HEIGHT, cx))
            .px(px(10.))
            // The bar is inert, so a press on it must not move the keyboard.
            // Without this the workspace root's `track_focus` would claim the
            // click.
            .on_any_mouse_down(|_, window, _cx| window.prevent_default())
            .bg(theme.surface)
            .border_t_1()
            .border_color(theme.border)
            .text_size(rugpui::TextSize::Xs.size(cx))
            .text_color(theme.text_muted)
            .child(div().flex_none().whitespace_nowrap().child(connection))
            .child(
                div()
                    .id("status-state")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when_some(state_color, |cell, color| cell.text_color(color))
                    // The cell is cut at the window's width; the whole of it
                    // is a hover away, and in the work area's card.
                    .tooltip(rugpui::tooltip_label(state.clone()))
                    .child(state),
            )
            .children(transaction.map(|(label, tip)| {
                div()
                    .id("status-transaction")
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(theme.accent)
                    .tooltip(rugpui::tooltip_label(tip))
                    .child(label)
            }))
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .child(if rows.is_empty() { NOTHING } else { rows }),
            )
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .child(if elapsed.is_empty() { NOTHING } else { elapsed }),
            )
            .into_any_element()
    }

    /// The write confirmation, while a query pane is waiting on one.
    ///
    /// Two buttons and the statement itself: a dialog that asked "are you
    /// sure?" without showing what it is about would be asking the user to
    /// remember rather than to read.
    pub(super) fn render_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.confirm.as_ref()?;
        let theme = theme(cx);
        let this = cx.entity();
        let dismiss = this.clone();

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .text_color(theme.text)
                    .child(ts!("query.confirm_body", count = pending.request.count)),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(
                        div()
                            .id("confirm-preview")
                            .track_scroll(&self.confirm_scroll)
                            .max_h(rugpui::scaled(200., cx))
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .p(px(8.))
                            .rounded_md()
                            .bg(theme.surface)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(rugpui::TextSize::Xs.size(cx))
                            .text_color(theme.text_muted)
                            .child(pending.request.preview.clone()),
                    )
                    .with_scrollbar("confirm-preview-scrollbar", &self.confirm_scroll),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("confirm-cancel", ts!("common.cancel"))
                            .variant(ButtonVariant::Secondary)
                            .focus_handle(&self.confirm_focus)
                            .on_click({
                                let this = this.clone();
                                move |_, window, cx| {
                                    this.update(cx, |workspace, cx| {
                                        workspace.answer_confirm(false, window, cx);
                                    });
                                }
                            }),
                    )
                    .child(
                        Button::new("confirm-run", ts!("query.confirm_run"))
                            .variant(ButtonVariant::Danger)
                            .on_click(move |_, window, cx| {
                                this.update(cx, |workspace, cx| {
                                    workspace.answer_confirm(true, window, cx);
                                });
                            }),
                    ),
            );

        Some(
            modal(
                "query-confirm",
                ts!("query.confirm_title"),
                rugpui::scaled(460., cx),
                body,
                move |window, cx| {
                    dismiss.update(cx, |workspace, cx| {
                        workspace.answer_confirm(false, window, cx);
                    });
                },
            )
            // On Cancel: the question is whether to write, and an `Enter`
            // meant for the editor behind it must not be what says yes.
            .initial_focus(&self.confirm_focus)
            .escape_dismisses(true)
            .into_any_element(),
        )
    }
}
