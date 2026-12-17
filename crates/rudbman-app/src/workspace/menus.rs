//! Menus.

use super::*;

impl Workspace {
    /// The menu of one explorer row.
    ///
    /// Node-kind driven, and the rows a kind cannot answer are left *out*
    /// rather than grayed: a schema has no "extract script" the way a table
    /// with no rows selected has no "copy", and offering one grayed for ever
    /// would be describing a command that never applies here. What *is* grayed
    /// is everything on a connection that is not open — the tree can still be
    /// read after a session dies, and none of these commands can run without
    /// one.
    ///
    /// The commands are the workspace's own methods rather than dispatched
    /// actions, and they are handed the node the menu was opened over rather
    /// than reading the selection: the two are the same thing today, because
    /// the tree moves the selection before it asks for a menu, and a row that
    /// acted on the selection would be one refactor away from acting on
    /// something else.
    pub(super) fn explorer_rows(&self, node: &NodeId, cx: &mut Context<Self>) -> Vec<MenuRow> {
        let this = cx.entity();
        let connection = node.connection();
        let live = self
            .connections
            .iter()
            .any(|open| open.id == connection && matches!(open.state, ConnectionState::Open(_)));
        let relation = node
            .as_target()
            .filter(|target| target.folder.is_relation());
        let scope = node.as_scope();
        let mut rows = Vec::new();

        if let Some(target) = relation {
            let object =
                |run: fn(&mut Workspace, ObjectTarget, &mut Window, &mut Context<Self>)| {
                    let this = this.clone();
                    let target = target.clone();
                    move |window: &mut Window, cx: &mut App| {
                        let target = target.clone();
                        this.update(cx, |workspace, cx| run(workspace, target, window, cx));
                    }
                };
            // First, because it is the shortest question a table can be asked:
            // what is in it. Only relations get it — a routine has no rows —
            // which the `relation` filter above has already settled.
            rows.push(
                MenuRow::new(ts!("menu.view_data"))
                    .enabled(live)
                    .on_activate(object(Workspace::open_data)),
            );
            // Beside it, because the second shortest question a table can be
            // asked is what it is made of — and unlike the detail panel, this
            // one can answer by changing it (§7.10).
            rows.push(
                MenuRow::new(ts!("menu.view_structure"))
                    .enabled(live)
                    .on_activate(object(Workspace::open_structure)),
            );
            rows.push(
                MenuRow::new(ts!("menu.query_object"))
                    .shortcut(format!("{SHORTCUT_MODIFIER}+Enter"))
                    .enabled(live)
                    .on_activate(object(|workspace, target, window, cx| {
                        workspace.open_query_for(&target, window, cx);
                    })),
            );
            rows.push(
                MenuRow::new(ts!("menu.add_to_builder"))
                    .enabled(live)
                    .on_activate(object(Workspace::add_to_builder)),
            );
            rows.push(
                MenuRow::new(ts!("menu.extract_script"))
                    .enabled(live)
                    .on_activate(object(Workspace::open_extract)),
            );
            rows.push(
                MenuRow::new(ts!("menu.transfer_table"))
                    .enabled(live)
                    .on_activate(object(Workspace::open_transfer)),
            );
            rows.push(MenuRow::separator());
        }

        // The copies act on every selected row when the one pressed is among
        // them — the tree keeps a selection of several under a right-click on
        // one of them for exactly this — and on the pressed row alone
        // otherwise.
        let selection = self.explorer.read(cx).selected_nodes(cx);
        let nodes = if selection.contains(node) {
            selection
        } else {
            vec![node.clone()]
        };
        let copies = self.copy_rows(node, &nodes, live, cx);
        if !copies.is_empty() {
            rows.extend(copies);
            rows.push(MenuRow::separator());
        }

        // The places a table would appear, which is where §7.10's create path
        // is offered: a schema, a catalog on a product whose schema level was
        // skipped, and the Tables folder under either. Left out entirely on the
        // rest — a table is not made inside another table, and the connection
        // root names no scope to make one in — because a row a kind cannot
        // answer is left out rather than grayed.
        let creatable = match node {
            NodeId::Schema { .. } | NodeId::Catalog { .. } => scope.clone(),
            NodeId::Folder {
                folder: Folder::Tables,
                scope,
                ..
            } => Some(scope.clone()),
            _ => None,
        };
        if let Some(scope) = creatable {
            let this = this.clone();
            rows.push(
                MenuRow::new(ts!("menu.new_table"))
                    .enabled(live)
                    .on_activate(move |window: &mut Window, cx: &mut App| {
                        let scope = scope.clone();
                        this.update(cx, |workspace, cx| {
                            workspace.open_new_table(connection, scope, window, cx);
                        });
                    }),
            );
        }

        // The connection root names no scope — a diagram of every catalog at
        // once is not a diagram — so its rows are drawn and grayed: the menu of
        // a row that offered nothing at all would read as a broken right-click.
        let scoped = |run: fn(
            &mut Workspace,
            ConnectionId,
            explorer::Scope,
            &mut Window,
            &mut Context<Self>,
        )| {
            let this = this.clone();
            let scope = scope.clone();
            move |window: &mut Window, cx: &mut App| {
                let Some(scope) = scope.clone() else {
                    return;
                };
                this.update(cx, |workspace, cx| {
                    run(workspace, connection, scope, window, cx)
                });
            }
        };
        rows.push(
            MenuRow::new(ts!("menu.erd"))
                .shortcut(format!("{SHORTCUT_MODIFIER}+E"))
                .enabled(live && scope.is_some())
                .on_activate(scoped(|workspace, connection, scope, window, cx| {
                    workspace.open_erd(ErdTarget { connection, scope }, window, cx);
                })),
        );
        rows.push(
            MenuRow::new(ts!("menu.backup_schema"))
                .enabled(live && scope.is_some())
                .on_activate(scoped(Workspace::open_backup)),
        );
        rows.push(
            MenuRow::new(ts!("menu.restore_schema"))
                .enabled(live && scope.is_some())
                .on_activate(scoped(Workspace::open_restore)),
        );
        // A connection's users and roles are no schema's, so the root is where
        // they are offered — and only on a product that keeps any.
        if matches!(node, NodeId::Connection(_)) && self.keeps_principals(connection) {
            let this = this.clone();
            rows.push(
                MenuRow::new(ts!("menu.users_roles"))
                    .enabled(live)
                    .on_activate(move |window: &mut Window, cx: &mut App| {
                        this.update(cx, |workspace, cx| {
                            workspace.open_security(connection, window, cx);
                        });
                    }),
            );
        }
        // The two commands nothing takes back, in a group of their own at the
        // bottom where a slip of the pointer is least likely to land, and only
        // on what they can remove — see [`removal`].
        let removals = self.removal_rows(node, live, cx);
        if !removals.is_empty() {
            rows.push(MenuRow::separator());
            rows.extend(removals);
        }
        rows.push(MenuRow::separator());
        let explorer = self.explorer.clone();
        let node = node.clone();
        rows.push(
            MenuRow::new(ts!("explorer.refresh"))
                .enabled(live)
                .on_activate(move |_window: &mut Window, cx: &mut App| {
                    explorer.update(cx, |explorer, cx| explorer.reload(&node, cx));
                }),
        );
        rows
    }

    /// The explorer menu's copies: the names of `nodes`, and for a table or a
    /// view the statements that read or fill them.
    ///
    /// Each row is left out where the row pressed cannot answer it — a
    /// folder has no name of its own to copy, a view takes no `INSERT` here —
    /// and acts on every row of `nodes` that can. The names are the tree's and
    /// need no session; the statements need the columns, which are asked for
    /// when the row is chosen.
    fn copy_rows(
        &self,
        node: &NodeId,
        nodes: &[NodeId],
        live: bool,
        cx: &mut Context<Self>,
    ) -> Vec<MenuRow> {
        let this = cx.entity();
        let mut rows = Vec::new();
        if !explorer::names_of(std::slice::from_ref(node)).is_empty() {
            let nodes = nodes.to_vec();
            rows.push(
                MenuRow::new(ts!("menu.copy_names"))
                    .shortcut(format!("{SHORTCUT_MODIFIER}+C"))
                    .on_activate(move |_window: &mut Window, cx: &mut App| {
                        Explorer::copy_names(&nodes, cx);
                    }),
            );
        }
        let Some(pressed) = node.as_target() else {
            return rows;
        };
        let statement = |label: SharedString, kind: CopiedStatement, wanted: fn(Folder) -> bool| {
            let targets: Vec<ObjectTarget> = nodes
                .iter()
                .filter_map(NodeId::as_target)
                .filter(|target| wanted(target.folder))
                .collect();
            let this = this.clone();
            MenuRow::new(label).enabled(live).on_activate(
                move |_window: &mut Window, cx: &mut App| {
                    let targets = targets.clone();
                    this.update(cx, |workspace, cx| {
                        workspace.copy_statements(targets, kind, cx);
                    });
                },
            )
        };
        if pressed.folder.is_relation() {
            rows.push(statement(
                ts!("menu.copy_select"),
                CopiedStatement::Select,
                Folder::is_relation,
            ));
        }
        if pressed.folder == Folder::Tables {
            rows.push(statement(
                ts!("menu.copy_insert"),
                CopiedStatement::Insert,
                |folder| folder == Folder::Tables,
            ));
        }
        rows
    }

    /// The menu of one connection tab.
    ///
    /// A right-click does not select the tab (see
    /// [`TabBar::on_context_menu`]), so every row here names the tab that was
    /// pressed rather than the one on screen. The two commands that open
    /// something into a work area bring that tab to the front first: they act
    /// on "the connection showing", and the alternative would be a new query
    /// pane appearing in a work area the user is not looking at.
    pub(super) fn connection_rows(&self, index: usize, cx: &mut Context<Self>) -> Vec<MenuRow> {
        let this = cx.entity();
        let live = self
            .connections
            .get(index)
            .is_some_and(|open| matches!(open.state, ConnectionState::Open(_)));
        let on_tab = |run: fn(&mut Workspace, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |workspace, cx| {
                    workspace.select_connection(index, window, cx);
                    run(workspace, window, cx);
                });
            }
        };

        let settled = self.connections.get(index).is_some_and(|open| {
            matches!(
                open.state,
                ConnectionState::Failed(_) | ConnectionState::Dead(_)
            )
        });
        let profile = self.connections.get(index).map(|open| open.profile.id);
        let securable = self
            .connections
            .get(index)
            .is_some_and(|open| self.keeps_principals(open.id));

        vec![
            MenuRow::new(ts!("menu.new_query"))
                .shortcut(format!("{SHORTCUT_MODIFIER}+T"))
                .enabled(live)
                .on_activate(on_tab(|workspace, window, cx| {
                    workspace.open_query("", window, cx);
                })),
            MenuRow::new(ts!("menu.new_builder"))
                .enabled(live)
                .on_activate(on_tab(|workspace, window, cx| {
                    workspace.open_builder(window, cx);
                })),
            // Not gated on the session: what was run can be read, searched
            // and copied with the connection down.
            MenuRow::new(ts!("menu.query_history"))
                .shortcut(format!("{SHORTCUT_MODIFIER}+Shift+H"))
                .on_activate(on_tab(|workspace, window, cx| {
                    workspace.open_history(window, cx);
                })),
            MenuRow::new(ts!("menu.users_roles"))
                .enabled(securable)
                .on_activate({
                    let this = this.clone();
                    move |window, cx| {
                        this.update(cx, |workspace, cx| {
                            let Some(connection) =
                                workspace.connections.get(index).map(|open| open.id)
                            else {
                                return;
                            };
                            workspace.select_connection(index, window, cx);
                            workspace.open_security(connection, window, cx);
                        });
                    }
                }),
            MenuRow::separator(),
            // A new attempt in the same tab, for one that never opened or whose
            // session has ended: what the card in its work area offers too.
            MenuRow::new(ts!("connect.reconnect"))
                .enabled(settled)
                .on_activate({
                    let this = this.clone();
                    move |window, cx| {
                        this.update(cx, |workspace, cx| {
                            workspace.select_connection(index, window, cx);
                            workspace.reconnect(index, window, cx);
                        });
                    }
                }),
            MenuRow::new(ts!("connect.edit_connection")).on_activate({
                let this = this.clone();
                move |window, cx| {
                    let Some(profile) = profile else {
                        return;
                    };
                    this.update(cx, |workspace, cx| {
                        workspace.edit_profile(profile, window, cx)
                    });
                }
            }),
            MenuRow::separator(),
            MenuRow::new(ts!("tab.close")).on_activate({
                let this = this.clone();
                move |window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.close_connection(index, window, cx);
                    });
                }
            }),
        ]
    }

    /// The menu of one tab of one pane's strip.
    ///
    /// The three closes are the strip's, the three pane commands are the
    /// layout's, and the split between them is the separator: above it the
    /// rows act on tabs, below it on the box holding them. "Close the other
    /// tabs" and "close the tabs to the right" exist nowhere else in the
    /// program — there is no gesture for them — which is exactly the case §7.8
    /// says a menu should grow an API for.
    pub(super) fn pane_tab_rows(
        &self,
        pane: PaneId,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Vec<MenuRow> {
        let this = cx.entity();
        let Some(area) = self.work_area() else {
            return Vec::new();
        };
        let count = area.panes.get(pane).map_or(0, |pane| pane.items().len());
        let lone_pane = area.panes.leaf_count() <= 1;
        let can_split = self
            .active_connection()
            .is_some_and(|open| matches!(open.state, ConnectionState::Open(_)));
        let close = |victims: Vec<usize>| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |workspace, cx| {
                    workspace.close_tabs(pane, &victims, window, cx);
                });
            }
        };
        let others: Vec<usize> = (0..count).filter(|other| *other != index).collect();
        let to_the_right: Vec<usize> = (index + 1..count).collect();
        let reopenable = can_split && !area.closed.is_empty();
        let close_tab = match CLOSE_TAB_SHORTCUT {
            Some((_, label)) => MenuRow::new(ts!("context.close_tab")).shortcut(label),
            None => MenuRow::new(ts!("context.close_tab")),
        };

        vec![
            MenuRow::new(ts!("context.rename_tab")).on_activate({
                let this = this.clone();
                move |window, cx| {
                    this.update(cx, |workspace, cx| {
                        workspace.begin_tab_name(pane, index, window, cx);
                    });
                }
            }),
            MenuRow::separator(),
            close_tab.on_activate(close(vec![index])),
            MenuRow::new(ts!("context.close_others"))
                .enabled(!others.is_empty())
                .on_activate(close(others)),
            MenuRow::new(ts!("context.close_right"))
                .enabled(!to_the_right.is_empty())
                .on_activate(close(to_the_right)),
            // Beside the closes it undoes. It reopens into the pane the
            // marker is on, which a right-click does not move — so the marker
            // goes to the pane that was right-clicked first.
            MenuRow::new(ts!("context.reopen_tab"))
                .shortcut(format!("{SHORTCUT_MODIFIER}+Shift+T"))
                .enabled(reopenable)
                .on_activate({
                    let this = this.clone();
                    move |window, cx| {
                        this.update(cx, |workspace, cx| {
                            workspace.mark_pane(pane);
                            workspace.reopen_closed_tab(window, cx);
                        });
                    }
                }),
            MenuRow::separator(),
            MenuRow::new(ts!("context.split_right"))
                .enabled(can_split)
                .shortcut(format!("{PANE_SHORTCUT_LABEL}+Shift+D"))
                .on_activate({
                    let this = this.clone();
                    move |window, cx| {
                        this.update(cx, |workspace, cx| {
                            workspace.split_pane(pane, Axis::Horizontal, window, cx);
                        });
                    }
                }),
            MenuRow::new(ts!("context.split_below"))
                .enabled(can_split)
                .shortcut(format!("{PANE_SHORTCUT_LABEL}+Shift+S"))
                .on_activate({
                    let this = this.clone();
                    move |window, cx| {
                        this.update(cx, |workspace, cx| {
                            workspace.split_pane(pane, Axis::Vertical, window, cx);
                        });
                    }
                }),
            MenuRow::new(ts!("context.close_pane"))
                .shortcut(format!("{PANE_SHORTCUT_LABEL}+W"))
                .enabled(!lone_pane)
                .on_activate({
                    let this = this.clone();
                    move |window, cx| {
                        this.update(cx, |workspace, cx| workspace.close_pane(pane, window, cx));
                    }
                }),
        ]
    }

    /// The menu of one row of the welcome screen's saved list.
    ///
    /// What there is to do with a saved connection: open it, which is what
    /// clicking the row already does, change it, copy it and delete it — the
    /// same four rulogman's welcome list offers, so the sibling applications'
    /// lists answer a right-click alike. The last three open the connection
    /// dialog over the row — with the copy made, or the delete question up —
    /// rather than doing anything from the menu itself: both end in a form or
    /// a question the dialog already has, and a delete from here is asked
    /// exactly as it is asked there.
    pub(super) fn profile_rows(&self, id: Uuid, cx: &mut Context<Self>) -> Vec<MenuRow> {
        let this = cx.entity();
        let dialog = |open: fn(&mut ConnectionDialog, Uuid, &mut Context<ConnectionDialog>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |workspace, cx| {
                    if workspace.close_overlays(window, cx) {
                        workspace
                            .connect
                            .update(cx, |dialog, cx| open(dialog, id, cx));
                        cx.notify();
                    }
                });
            }
        };
        vec![
            MenuRow::new(ts!("context.connect")).on_activate({
                let this = this.clone();
                move |window, cx| {
                    this.update(cx, |workspace, cx| workspace.open_profile(id, window, cx));
                }
            }),
            MenuRow::separator(),
            MenuRow::new(ts!("context.edit")).on_activate(dialog(ConnectionDialog::open_at)),
            MenuRow::new(ts!("context.duplicate"))
                .on_activate(dialog(ConnectionDialog::open_duplicating)),
            MenuRow::separator(),
            MenuRow::new(ts!("context.delete"))
                .on_activate(dialog(ConnectionDialog::open_deleting)),
        ]
    }
}
