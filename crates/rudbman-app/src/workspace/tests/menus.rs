use super::*;

#[gpui::test]
fn creating_in_a_default_schema_refreshes_its_catalog(cx: &mut gpui::TestAppContext) {
    let (window, connection) = workspace_over_h2("explorer-refresh-default-schema", cx);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let explorer = window
        .update(cx, |workspace, _window, _cx| workspace.explorer.clone())
        .unwrap();
    let _subscription = cx.update(|cx| {
        let seen = seen.clone();
        cx.subscribe(&explorer, move |_explorer, event, _cx| {
            if let ExplorerEvent::Load { node, .. } = event {
                seen.borrow_mut().push(node.clone());
            }
        })
    });
    let folder = |catalog: &str| NodeId::Folder {
        connection,
        scope: explorer::Scope {
            catalog: Some(catalog.into()),
            schema: Some("PUBLIC".into()),
        },
        folder: Folder::Tables,
    };
    for catalog in [Some("catalog".to_string()), None] {
        seen.borrow_mut().clear();
        window
            .update(cx, |workspace, window, cx| {
                workspace.explorer.update(cx, |explorer, cx| {
                    explorer.update_source(cx, |source| {
                        source.set_children(folder("catalog"), vec![]);
                        source.set_children(folder("other"), vec![]);
                    })
                });
                workspace.open_new_table(
                    connection,
                    explorer::Scope {
                        catalog: catalog.clone(),
                        schema: None,
                    },
                    window,
                    cx,
                );
                let pane = active_pane(workspace);
                let item =
                    &area(workspace).panes.get(pane).unwrap().items()[active_tab(workspace, pane)];
                let PaneItem::TableStruct(panel) = item else {
                    panic!("the new table editor is open")
                };
                panel.update(cx, |_panel, cx| {
                    cx.emit(crate::struct_pane::StructPaneEvent::Created(ObjectTarget {
                        connection,
                        catalog: catalog.clone(),
                        schema: None,
                        folder: Folder::Tables,
                        name: "NOTE".into(),
                    }))
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert!(seen.borrow().contains(&folder("catalog")));
        assert_eq!(seen.borrow().contains(&folder("other")), catalog.is_none());
    }
}

#[gpui::test]
fn a_created_table_and_the_refresh_menu_invalidate_the_right_scope(cx: &mut gpui::TestAppContext) {
    use rugpui::{ChildState, TreeSource};
    let (window, connection) = workspace_over_h2("explorer-refresh-created", cx);
    let tables = NodeId::Folder {
        connection,
        scope: public(),
        folder: Folder::Tables,
    };
    let views = NodeId::Folder {
        connection,
        scope: public(),
        folder: Folder::Views,
    };
    let other = NodeId::Folder {
        connection,
        scope: explorer::Scope {
            catalog: None,
            schema: Some("OTHER".into()),
        },
        folder: Folder::Tables,
    };
    window
        .update(cx, |workspace, window, cx| {
            workspace.explorer.update(cx, |explorer, cx| {
                explorer.update_source(cx, |source| {
                    for folder in [&tables, &views, &other] {
                        source.set_children(folder.clone(), vec![]);
                    }
                })
            });
            workspace.open_new_table(connection, public(), window, cx);
            let pane = active_pane(workspace);
            let item =
                &area(workspace).panes.get(pane).unwrap().items()[active_tab(workspace, pane)];
            let PaneItem::TableStruct(panel) = item else {
                panic!("the new table editor is open")
            };
            workspace
                .session_of(connection)
                .unwrap()
                .session()
                .execute(&rudbman_jdbc::StatementSpec::new(
                    "create table PUBLIC.NOTE (ID integer)",
                ))
                .unwrap();
            panel.update(cx, |_panel, cx| {
                cx.emit(crate::struct_pane::StructPaneEvent::Created(object(
                    connection, "NOTE",
                )))
            });
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |workspace, window, cx| {
            workspace.explorer.update(cx, |explorer, cx| {
                explorer.update_source(cx, |source| {
                    let ChildState::Loaded(children) = source.children(Some(&tables)) else {
                        panic!("the table list was refreshed");
                    };
                    assert!(
                        children.iter().any(|node| node
                            .as_target()
                            .is_some_and(|target| target.name == "NOTE"))
                    );
                    assert!(matches!(
                        source.children(Some(&views)),
                        ChildState::Loaded(_)
                    ));
                    assert_eq!(source.children(Some(&other)), ChildState::Loaded(vec![]));
                    source.set_children(tables.clone(), vec![]);
                    source.set_children(views.clone(), vec![]);
                })
            });
            let schema = NodeId::Schema {
                connection,
                catalog: None,
                name: "PUBLIC".into(),
            };
            let rows = workspace.explorer_rows(&schema, cx);
            context_menu::row(&rows, &ts!("explorer.refresh")).activate(window, cx);
            workspace.explorer.update(cx, |explorer, cx| {
                explorer.update_source(cx, |source| {
                    assert_eq!(source.children(Some(&tables)), ChildState::Loading);
                    assert_eq!(source.children(Some(&views)), ChildState::Loading);
                    assert_eq!(source.children(Some(&other)), ChildState::Loaded(vec![]));
                })
            });
        })
        .unwrap();
}

/// A right-click on a tree row asks the shell for a menu, and what that
/// menu carries follows the kind of node it was raised over: a command a
/// node cannot answer is left out rather than grayed for ever, and the
/// commands that need a scope are grayed on the one node that names none.
#[gpui::test]
fn a_tree_menu_offers_what_its_node_can_answer(cx: &mut gpui::TestAppContext) {
    let (window, connection) = workspace_over_h2("tree-menu", cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();

    let table = NodeId::Object {
        connection,
        scope: public(),
        folder: explorer::Folder::Tables,
        name: "PERSON".to_string(),
    };
    let routine = NodeId::Object {
        connection,
        scope: public(),
        folder: explorer::Folder::Procedures,
        name: "DO_IT".to_string(),
    };
    let folder = NodeId::Folder {
        connection,
        scope: public(),
        folder: explorer::Folder::Tables,
    };
    let views = NodeId::Folder {
        connection,
        scope: public(),
        folder: explorer::Folder::Views,
    };
    let schema = NodeId::Schema {
        connection,
        catalog: None,
        name: "PUBLIC".to_string(),
    };
    let root = NodeId::Connection(connection);

    window
        .update(&mut cx, |workspace, _window, cx| {
            // A relation answers everything.
            let rows = workspace.explorer_rows(&table, cx);
            let mut expected = relation_labels();
            expected.extend(table_copy_labels());
            expected.extend(scope_labels_with(&[
                "menu.truncate_table",
                "menu.drop_table",
            ]));
            assert_eq!(context_menu::labels(&rows), expected);
            assert!(context_menu::grayed(&rows).is_empty());

            // A routine is an object and not a relation: `SELECT * FROM` a
            // procedure is not a statement, so those rows are absent rather
            // than grayed. Its name can still be copied, and it can be
            // dropped.
            let mut expected = name_copy_labels();
            expected.extend(scope_labels_with(&["menu.drop_procedure"]));
            assert_eq!(
                context_menu::labels(&workspace.explorer_rows(&routine, cx)),
                expected,
                "a table is not made inside a procedure either"
            );

            // A schema and the Tables folder under it are the places a
            // table would appear, and the only rows that offer to make one
            // (§7.10).
            let mut with_create = vec![ts!("menu.new_table").to_string()];
            with_create.extend(scope_labels());
            let mut named = name_copy_labels();
            named.push(ts!("menu.new_table").to_string());
            // A schema can be dropped; a folder is this program's grouping and
            // names nothing the server could drop.
            named.extend(scope_labels_with(&["menu.drop_schema"]));
            assert_eq!(
                context_menu::labels(&workspace.explorer_rows(&schema, cx)),
                named
            );
            // A folder's label is this program's word, not a name to copy.
            assert_eq!(
                context_menu::labels(&workspace.explorer_rows(&folder, cx)),
                with_create
            );
            assert_eq!(
                context_menu::labels(&workspace.explorer_rows(&views, cx)),
                scope_labels(),
                "a CREATE TABLE under Views would put it where it is not listed"
            );

            // The connection root names no scope — a diagram of every
            // catalog at once is not a diagram — so it keeps the rows and
            // grays them. It offers no new table for the same reason: there
            // is no schema to make one in. What it does name is the server's
            // users and roles, which belong to no schema.
            let rows = workspace.explorer_rows(&root, cx);
            let mut root_labels = scope_labels();
            root_labels.insert(3, ts!("menu.users_roles").to_string());
            assert_eq!(context_menu::labels(&rows), root_labels);
            assert_eq!(context_menu::grayed(&rows), scope_labels()[..3]);
        })
        .expect("the window is open");

    // A connection that never opened grays everything: the tree can still
    // be read, and none of these commands can run without a session.
    window
        .update(&mut cx, |workspace, _window, cx| {
            let id = next_connection_id();
            workspace.connections.push(Connection {
                id,
                profile: unopenable_profile("dead"),
                state: ConnectionState::Failed("refused".into()),
                work: WorkArea::new(),
            });
            let node = NodeId::Object {
                connection: id,
                scope: public(),
                folder: explorer::Folder::Tables,
                name: "PERSON".to_string(),
            };
            let rows = workspace.explorer_rows(&node, cx);
            // Copying the name needs no session; the statements read the
            // columns, and do.
            let mut expected = relation_labels();
            expected.pop();
            expected.push(ts!("menu.copy_select").to_string());
            expected.push(ts!("menu.copy_insert").to_string());
            expected.extend(scope_labels_with(&[
                "menu.truncate_table",
                "menu.drop_table",
            ]));
            expected.retain(|label| !label.is_empty());
            assert_eq!(
                context_menu::grayed(&rows),
                expected,
                "a dead connection offered a live command"
            );
        })
        .expect("the window is open");

    // The whole path, from the widget's event to a menu on screen: the
    // explorer promotes it, the shell keeps it, and the frame draws.
    let at = gpui::point(px(120.), px(90.));
    window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.explorer.update(cx, |_explorer, cx| {
                cx.emit(ExplorerEvent::ContextMenu {
                    node: table.clone(),
                    position: at,
                    by_keyboard: false,
                });
            });
        })
        .expect("the window is open");
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, _cx| {
            let menu = workspace.context_menu.as_ref().expect("a menu is open");
            assert_eq!(menu.position, at);
            assert!(matches!(&menu.target, ContextTarget::Explorer(node) if **node == table));
        })
        .expect("the window is open");

    // An error row names nothing — it is the sentence saying why its parent
    // could not be read — so it gets no menu at all, and the one that was
    // open is left where it is rather than replaced by an empty panel.
    window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.context_menu = None;
            workspace.explorer.update(cx, |_explorer, cx| {
                cx.emit(ExplorerEvent::ContextMenu {
                    node: NodeId::Error(Box::new(table.clone())),
                    position: at,
                    by_keyboard: false,
                });
            });
        })
        .expect("the window is open");
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, _cx| {
            assert!(
                workspace.context_menu.is_none(),
                "an error row was given a menu of grayed rows"
            );
        })
        .expect("the window is open");
}

/// "Close the other tabs" is a command with no gesture behind it, and the
/// keyboard has to end up in the tab that stays: the strip is a place a
/// user closes several tabs in a row from, and a focus that fell back to
/// the shell would swallow the editor shortcuts in between.
#[gpui::test]
fn closing_the_other_tabs_leaves_the_keyboard_in_the_one_that_stays(cx: &mut gpui::TestAppContext) {
    let (window, _connection) = workspace_over_h2("tab-menu", cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

    let pane = window
        .update(&mut cx, |workspace, window, cx| {
            for sql in ["select 1", "select 2", "select 3"] {
                workspace.open_query(sql, window, cx);
            }
            workspace.active_pane().expect("a work area is open")
        })
        .expect("the window is open");
    cx.run_until_parked();

    window
        .update(&mut cx, |workspace, _window, cx| {
            assert_eq!(tab_titles(workspace, pane, cx).len(), 3);
            assert_eq!(active_tab(workspace, pane), 2);
        })
        .expect("the window is open");

    // Raised over the *first* tab, which is not the one on top: a right
    // click selects no tab, so the menu has to act on what was pressed.
    let rows = window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.pane_tab_rows(pane, 0, cx)
        })
        .expect("the window is open");
    assert_eq!(
        context_menu::labels(&rows),
        [
            ts!("context.rename_tab").to_string(),
            String::new(),
            ts!("context.close_tab").to_string(),
            ts!("context.close_others").to_string(),
            ts!("context.close_right").to_string(),
            ts!("context.reopen_tab").to_string(),
            String::new(),
            ts!("context.split_right").to_string(),
            ts!("context.split_below").to_string(),
            ts!("context.close_pane").to_string(),
        ]
    );
    assert!(
        !context_menu::row(&rows, &ts!("context.close_pane")).is_enabled(),
        "the last pane of a work area was offered for closing"
    );

    cx.update(|window, cx| {
        context_menu::row(&rows, &ts!("context.close_others")).activate(window, cx);
    });
    cx.run_until_parked();

    window
        .update(&mut cx, |workspace, window, cx| {
            assert_eq!(tab_titles(workspace, pane, cx).len(), 1);
            assert_eq!(active_tab(workspace, pane), 0);
            let editor = workspace
                .active_query()
                .expect("the tab that stayed is the query pane")
                .read(cx)
                .focus_handle(cx);
            assert!(
                editor.is_focused(window),
                "the keyboard was left on an editor nothing renders"
            );

            // And with one tab left, both of the multi-tab rows say so.
            let rows = workspace.pane_tab_rows(pane, 0, cx);
            assert!(!context_menu::row(&rows, &ts!("context.close_others")).is_enabled());
            assert!(!context_menu::row(&rows, &ts!("context.close_right")).is_enabled());
        })
        .expect("the window is open");
}

/// The tabs to the right go and the ones to the left stay, whichever tab is
/// on top.
#[gpui::test]
fn closing_the_tabs_to_the_right_keeps_the_ones_before_them(cx: &mut gpui::TestAppContext) {
    let (window, _connection) = workspace_over_h2("tab-menu-right", cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

    let pane = window
        .update(&mut cx, |workspace, window, cx| {
            for sql in ["select 1", "select 2", "select 3"] {
                workspace.open_query(sql, window, cx);
            }
            workspace.active_pane().expect("a work area is open")
        })
        .expect("the window is open");
    cx.run_until_parked();

    let before = window
        .update(&mut cx, |workspace, _window, cx| {
            tab_titles(workspace, pane, cx)
        })
        .expect("the window is open");

    let rows = window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.pane_tab_rows(pane, 1, cx)
        })
        .expect("the window is open");
    cx.update(|window, cx| {
        context_menu::row(&rows, &ts!("context.close_right")).activate(window, cx);
    });
    cx.run_until_parked();

    window
        .update(&mut cx, |workspace, _window, cx| {
            assert_eq!(tab_titles(workspace, pane, cx), before[..2]);
            assert_eq!(
                active_tab(workspace, pane),
                1,
                "the last tab left is on top"
            );
        })
        .expect("the window is open");
}

/// A connection tab's menu acts on the tab that was pressed rather than on
/// the one showing, and grays what needs a session.
#[gpui::test]
fn a_connection_tab_menu_acts_on_the_tab_it_was_raised_over(cx: &mut gpui::TestAppContext) {
    let (window, _connection) = workspace_over_h2("conn-menu", cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

    window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.connections.push(Connection {
                id: next_connection_id(),
                profile: unopenable_profile("refused"),
                state: ConnectionState::Failed("no driver".into()),
                work: WorkArea::new(),
            });

            let live = workspace.connection_rows(0, cx);
            assert_eq!(
                context_menu::labels(&live),
                [
                    ts!("menu.new_query").to_string(),
                    ts!("menu.new_builder").to_string(),
                    ts!("menu.query_history").to_string(),
                    ts!("menu.users_roles").to_string(),
                    String::new(),
                    ts!("connect.reconnect").to_string(),
                    ts!("connect.edit_connection").to_string(),
                    String::new(),
                    ts!("tab.close").to_string(),
                ]
            );
            // A live tab has nothing to reconnect; everything else is there.
            assert_eq!(
                context_menu::grayed(&live),
                [ts!("connect.reconnect").to_string()]
            );

            let dead = workspace.connection_rows(1, cx);
            assert!(context_menu::row(&dead, &ts!("connect.reconnect")).is_enabled());
            assert!(!context_menu::row(&dead, &ts!("menu.new_query")).is_enabled());
            assert!(!context_menu::row(&dead, &ts!("menu.new_builder")).is_enabled());
            assert!(
                !context_menu::row(&dead, &ts!("menu.users_roles")).is_enabled(),
                "users and roles are read and changed over a session"
            );
            assert!(
                context_menu::row(&dead, &ts!("menu.query_history")).is_enabled(),
                "what was run can be read with the connection down"
            );
            assert!(
                context_menu::row(&dead, &ts!("tab.close")).is_enabled(),
                "a tab that failed to open still has to be closable"
            );
        })
        .expect("the window is open");

    // "Users and roles…" opens the dialog over the pressed tab's session.
    let rows = window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.connection_rows(0, cx)
        })
        .expect("the window is open");
    cx.update(|window, cx| {
        context_menu::row(&rows, &ts!("menu.users_roles")).activate(window, cx);
    });
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, cx| {
            assert!(workspace.security.read(cx).is_open());
            assert!(workspace.dialog_open(cx), "the dialog holds the keyboard");
        })
        .expect("the window is open");
    cx.dispatch_action(crate::DismissDialog);
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, cx| {
            assert!(
                !workspace.security.read(cx).is_open(),
                "with nothing staged, Escape closes it"
            );
        })
        .expect("the window is open");

    // Closing acts on the pressed tab, not on the one on screen.
    let rows = window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.connection_rows(1, cx)
        })
        .expect("the window is open");
    cx.update(|window, cx| {
        context_menu::row(&rows, &ts!("tab.close")).activate(window, cx);
    });
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, _cx| {
            assert_eq!(workspace.connections.len(), 1);
            assert_eq!(workspace.active_connection, 0);
        })
        .expect("the window is open");
}

/// The welcome list's menu offers the two things there are to do with a
/// saved connection, and "edit…" opens the dialog rather than a session.
#[gpui::test]
fn the_welcome_menu_opens_the_dialog_over_the_row(cx: &mut gpui::TestAppContext) {
    let saved = unopenable_profile("saved");
    let window = workspace_over_welcome(std::slice::from_ref(&saved), cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();

    let at = gpui::point(px(60.), px(200.));
    window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.open_context_menu(ContextTarget::Profile(saved.id), at, cx);
        })
        .expect("the window is open");
    cx.run_until_parked();

    let rows = window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.profile_rows(saved.id, cx)
        })
        .expect("the window is open");
    assert_eq!(
        context_menu::labels(&rows),
        [
            ts!("context.connect").to_string(),
            String::new(),
            ts!("context.edit").to_string(),
            ts!("context.duplicate").to_string(),
            String::new(),
            ts!("context.delete").to_string(),
        ]
    );

    cx.update(|window, cx| {
        context_menu::row(&rows, &ts!("context.edit")).activate(window, cx);
    });
    cx.run_until_parked();

    window
        .update(&mut cx, |workspace, _window, cx| {
            assert!(
                workspace.connect.read(cx).is_open(),
                "the row did not open the dialog"
            );
            assert!(
                workspace.connections.is_empty(),
                "editing a profile opened a session"
            );
            // Opening a dialog closes the menu that led to it, the way
            // every other overlay does.
            assert!(workspace.context_menu.is_none());
        })
        .expect("the window is open");
}

/// `Escape` closes the context menu before it closes anything else — the
/// shell's own and the panes' alike, which take the key themselves — and
/// leaves the dialog stack exactly as it was, so the next press finds it.
#[gpui::test]
fn escape_closes_the_context_menu_before_the_dialog_under_it(cx: &mut gpui::TestAppContext) {
    let (window, connection) = workspace_over_h2("escape-menu", cx);
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

    let query = window
        .update(&mut cx, |workspace, window, cx| {
            workspace.open_query("select 1", window, cx);
            workspace.open_about(window, cx);
            workspace.open_context_menu(
                ContextTarget::Connection(0),
                gpui::point(px(30.), px(10.)),
                cx,
            );
            workspace.active_query().expect("the pane is open").clone()
        })
        .expect("the window is open");
    // A pane menu of its own, which the shell has to reach as well: a right
    // click moves no pane marker, so the pane holding one is not
    // necessarily the active one.
    window
        .update(&mut cx, |_workspace, _window, cx| {
            query.update(cx, |pane, cx| {
                pane.open_editor_menu(gpui::point(px(40.), px(80.)), cx);
            });
        })
        .expect("the window is open");
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, cx| {
            assert!(workspace.context_menu.is_none(), "the shell menu stayed");
            assert!(
                !query.read(cx).has_context_menu(),
                "the pane's own menu was left behind the one the shell owns"
            );
            assert!(
                workspace.about.read(cx).is_open(),
                "the dialog under the menu went with it"
            );
        })
        .expect("the window is open");

    // And the next press finds the dialog, which is the whole point of the
    // menu going first rather than instead.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, cx| {
            assert!(!workspace.about.read(cx).is_open());
        })
        .expect("the window is open");

    // Opening the application dropdown puts a context menu away, because
    // both of them lay a full-window backdrop.
    window
        .update(&mut cx, |workspace, _window, cx| {
            workspace.open_context_menu(
                ContextTarget::Explorer(Box::new(NodeId::Connection(connection))),
                gpui::point(px(30.), px(10.)),
                cx,
            );
            workspace.set_menu_open(true, cx);
            assert!(workspace.context_menu.is_none());
            assert!(workspace.menu_open);
        })
        .expect("the window is open");
}

/// The menus open from the keyboard, on their first row: `F10` the
/// application menu (off macOS, where the ☰ button is), `Shift+F10` the
/// explorer's selected node and the SQL editor at its caret. The grid's half
/// is the data pane's own test.
#[gpui::test]
fn the_menus_open_from_the_keyboard(cx: &mut gpui::TestAppContext) {
    let (window, id) = workspace_over_h2_with(
        "menus-keyboard",
        &[
            "create table KEYS_T (ID int primary key)",
            "insert into KEYS_T values (1)",
        ],
        cx,
    );
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    window
        .update(&mut cx, |workspace, window, cx| {
            workspace.focus_shell(window, cx);
        })
        .expect("the window is open");
    cx.run_until_parked();

    if !cfg!(target_os = "macos") {
        cx.dispatch_action(rugpui::OpenAppMenu);
        cx.run_until_parked();
        window
            .update(&mut cx, |workspace, _window, cx| {
                assert!(workspace.menu_open && workspace.menu_by_keyboard);
                workspace.set_menu_open(false, cx);
            })
            .expect("the window is open");
    }

    select_table(&window, &mut cx, id, "PUBLIC", "KEYS_T");
    window
        .update(&mut cx, |workspace, window, cx| {
            workspace
                .explorer
                .update(cx, |explorer, cx| explorer.take_focus(window, cx));
        })
        .expect("the window is open");
    cx.run_until_parked();
    cx.dispatch_action(rugpui::OpenContextMenu);
    cx.run_until_parked();
    window
        .update(&mut cx, |workspace, _window, _cx| {
            let menu = workspace.context_menu.as_ref().expect("a menu is open");
            assert!(menu.by_keyboard);
            assert!(matches!(&menu.target, ContextTarget::Explorer(_)));
            workspace.context_menu = None;
        })
        .expect("the window is open");

    let query = window
        .update(&mut cx, |workspace, window, cx| {
            let query = workspace
                .open_query("select 1", window, cx)
                .expect("a live connection");
            query.update(cx, |pane, cx| pane.focus_editor(window, cx));
            query
        })
        .expect("the window is open");
    cx.run_until_parked();
    cx.dispatch_action(rugpui::OpenContextMenu);
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(
            query.read(cx).has_context_menu(),
            "the editor's menu opened"
        );
    });
}

/// "Copy SELECT statement" and "Copy INSERT statement" read the columns of
/// every table they are given and put one statement per table on the
/// clipboard, in the order the tables came.
#[gpui::test]
fn the_copied_statements_name_every_column_of_every_table(cx: &mut gpui::TestAppContext) {
    let (window, connection) = workspace_over_h2_with(
        "copy-statements",
        &[
            "CREATE TABLE PERSON (ID INTEGER PRIMARY KEY, NAME VARCHAR(40))",
            "CREATE TABLE CITY (CODE CHAR(3), \"Full Name\" VARCHAR(80))",
        ],
        cx,
    );
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    let table = |name: &str| ObjectTarget {
        connection,
        catalog: None,
        schema: Some("PUBLIC".to_string()),
        folder: explorer::Folder::Tables,
        name: name.to_string(),
    };
    let copied = |kind, cx: &mut gpui::VisualTestContext| {
        window
            .update(cx, |workspace, _window, cx| {
                workspace.copy_statements(vec![table("PERSON"), table("CITY")], kind, cx);
            })
            .expect("the window is open");
        cx.run_until_parked();
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("something was copied")
    };

    assert_eq!(
        copied(CopiedStatement::Select, &mut cx),
        "SELECT ID,\n       NAME\n  FROM PUBLIC.PERSON;\n\n\
         SELECT CODE,\n       \"Full Name\"\n  FROM PUBLIC.CITY;"
    );
    assert_eq!(
        copied(CopiedStatement::Insert, &mut cx),
        "INSERT INTO PUBLIC.PERSON\n       (ID,\n        NAME)\nVALUES (:ID,\n        :NAME);\n\n\
         INSERT INTO PUBLIC.CITY\n       (CODE,\n        \"Full Name\")\nVALUES (:CODE,\n        :Full_Name);"
    );
}
