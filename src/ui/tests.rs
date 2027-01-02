//! Exercise the desktop layout with an isolated queue, no desktop, network or clipboard access.
use super::*;
use egui::{Context, Event, Key, Modifiers, RawInput};
use std::time::Instant;

pub(super) fn with_desktop(run: impl FnOnce(&mut Drift, &Context, &Path)) {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    let events = queue.subscribe(|| {});
    let ctx = Context::default();
    let mut desktop = Drift::with_services(
        Ok(queue),
        Some(events),
        crate::clipboard::Clipboard::isolated(),
        None,
        None,
    );
    run(&mut desktop, &ctx, &dir);
    drop(desktop);
    fs::remove_dir_all(dir).unwrap();
}
fn frame(app: &mut Drift, ctx: &Context, mut events: Vec<Event>, size: [f32; 2]) {
    let modifiers = events
        .iter()
        .find_map(|e| match e {
            Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        })
        .unwrap_or_default();
    events.insert(0, Event::ModifiersChanged(modifiers));
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
            events,
            ..Default::default()
        },
        |ui| app.render(ui),
    );
    output.textures_delta.clear();
    assert!(
        !ctx.tessellate(output.shapes, output.pixels_per_point)
            .is_empty()
    );
}

#[test]
fn keyboard_focus_and_small_viewport() {
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        queue
            .enqueue(
                "https://example.org/example.pdf",
                dir,
                true,
                Default::default(),
            )
            .unwrap();
        let key = |key, modifiers| Event::Key {
            modifiers,
            key,
            repeat: false,
            pressed: true,
            physical_key: None,
        };
        let size = [925., 560.];
        frame(app, ctx, vec![], size);
        frame(app, ctx, vec![key(Key::A, Modifiers::COMMAND)], size);
        assert_eq!(app.selection.ids().len(), 1);
        frame(app, ctx, vec![key(Key::F, Modifiers::COMMAND)], size);
        frame(app, ctx, vec![key(Key::Delete, Modifiers::NONE)], size);
        assert!(app.dialog.is_none());
        frame(
            app,
            ctx,
            vec![Event::Paste("https://example.org".into())],
            size,
        );
        assert_eq!(app.search, "https://example.org");
        assert!(app.dialog.is_none());
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("history-search")));
        frame(app, ctx, vec![key(Key::F1, Modifiers::NONE)], [462., 280.]);
        assert!(matches!(app.dialog, Some(Dialog::Help(_))));
        frame(app, ctx, vec![], [462., 280.]);
    });
}

#[test]
#[ignore = "Measure the frontend separately in a release build"]
fn history_render_budget() {
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let urls = (0..10_000)
            .map(|i| format!("https://example.org/item-{i:05}.bin"))
            .collect::<Vec<_>>()
            .join("\n");
        queue.enqueue(&urls, dir, true, Default::default()).unwrap();
        let jobs = queue.snapshot().0;
        assert_eq!(jobs.len(), 10_000);
        for count in [0, 1, jobs.len()] {
            app.selection.edit().clear();
            app.selection
                .edit()
                .extend(jobs.iter().rev().take(count).map(|job| job.id.clone()));
            let mut samples = Vec::new();
            let size = [1100., 700.];
            let mut names = HashSet::new();
            for i in 0..130 {
                let events = vec![
                    Event::PointerMoved(egui::pos2(475., 370.)),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -90.),
                        modifiers: Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                    },
                ];
                let start = Instant::now();
                frame(app, ctx, events, size);
                if i >= 10 {
                    samples.push(start.elapsed());
                }
                if let Some(id) = &app.first_row {
                    names.insert(id.clone());
                }
            }
            assert!(names.len() > 30, "must scroll to distinct rows");
            samples.sort_unstable();
            eprintln!(
                "10k rows with {count} selected, layout and tessellation: p50 {:?}, p95 {:?}, worst {:?}",
                samples[60], samples[113], samples[119]
            );
            assert!(samples[113] < Duration::from_secs_f64(1. / 60.));
        }
        let size = [1100., 700.];
        app.search = "item-00042".into();
        let start = Instant::now();
        frame(app, ctx, vec![], size);
        let search = start.elapsed();
        assert_eq!(app.first_row.as_deref(), Some("item-00042.bin"));
        eprintln!("10k rows, search {search:?}");
        assert!(search < Duration::from_millis(100));
    });
}

#[test]
fn browser_review_is_pending_and_sensitive_fields_clear_on_edit() {
    with_desktop(|app, ctx, _| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        app.launches = Some(rx);
        let target = "https://site.test/manual.pdf?version=1";
        tx.send(Launch::BrowserReview {
            url: target.into(),
            referer: "https://site.test/".into(),
            user_agent: "Browser/1".into(),
        })
        .unwrap();
        frame(app, ctx, vec![], [1100., 700.]);
        let Some(Dialog::Add { links, access, .. }) = app.dialog.as_mut() else {
            panic!("missing browser review")
        };
        assert_eq!(links, target);
        assert_eq!(access.referer, "https://site.test/");
        assert_eq!(access.user_agent, "Browser/1");
        assert!(access.login.is_empty());
        access.login = "saved-name".into();
        *links = "https://other.test/report".into();
        frame(app, ctx, vec![], [1100., 700.]);
        let Some(Dialog::Add { access, .. }) = app.dialog.take() else {
            panic!("missing edited browser review")
        };
        assert!(
            access.referer.is_empty() && access.user_agent.is_empty() && access.login.is_empty()
        );
        assert!(app.queue.as_ref().unwrap().snapshot().0.is_empty());
    });
}

#[test]
fn external_links_wait_for_the_active_dialog_and_never_start_a_transfer() {
    with_desktop(|app, ctx, _| {
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        app.launches = Some(rx);
        app.dialog = Some(Dialog::Message("Open dialog".into()));
        tx.send(Launch::Add {
            url: "https://example.org/a".into(),
            referer: Some("https://example.org/".into()),
        })
        .unwrap();
        tx.send(Launch::Grab("https://example.org/docs/".into()))
            .unwrap();
        let size = [1100., 700.];
        frame(app, ctx, vec![], size);
        assert!(matches!(app.dialog, Some(Dialog::Message(_))));
        app.dialog = None;
        frame(app, ctx, vec![], size);
        let Some(Dialog::Add { links, access, .. }) = app.dialog.take() else {
            panic!("missing review")
        };
        assert_eq!(links, "https://example.org/a");
        assert_eq!(access.referer, "https://example.org/");
        assert!(access.login.is_empty());
        frame(app, ctx, vec![], size);
        assert!(app.grabber.open && !app.grabber.running());
        assert!(app.queue.as_ref().unwrap().snapshot().0.is_empty());
    });
}

#[test]
fn change_language_and_render_catalogs_at_two_widths() {
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        queue
            .enqueue(
                "https://example.org/Settings",
                dir,
                true,
                Default::default(),
            )
            .unwrap();
        let (_, mut settings, _) = queue.snapshot();
        settings.desktop.history.queue = true;
        settings.desktop.history.category = true;
        settings.desktop.history.received = true;
        settings.desktop.history.limit = true;
        settings.desktop.history.folder = true;
        settings.desktop.history.description = true;
        settings.desktop.history.site = true;
        settings.desktop.history.added = true;
        settings.desktop.history.finished = true;
        for code in locale::tags().chain(["en"]) {
            settings.desktop.language = code.into();
            queue
                .request_settings(
                    dir.into(),
                    settings.active,
                    settings.connections,
                    false,
                    settings.automation.limits,
                    settings.desktop.clone(),
                )
                .recv()
                .unwrap()
                .unwrap();
            frame(app, ctx, vec![], [1366., 768.]);
            assert_eq!(app.language, Some(code));
            assert_eq!(locale::rtl(), matches!(code, "ar" | "ur" | "fa" | "he"));
            frame(app, ctx, vec![], [925., 560.]);
            app.add_dialog(&settings, "https://example.org/Settings".into());
            frame(app, ctx, vec![], [925., 560.]);
            if let Some(Dialog::Add {
                stream,
                record_seconds,
                ..
            }) = &mut app.dialog
            {
                *stream = true;
                *record_seconds = 60;
            }
            frame(app, ctx, vec![], [1366., 768.]);
            frame(app, ctx, vec![], [925., 560.]);
            app.dialog = None;
            let (jobs, saved, _) = queue.snapshot();
            assert_eq!(saved.desktop.language, code);
            assert_eq!(jobs[0].name, "Settings");
            app.dialog = Some(Dialog::Properties(jobs[0].id.clone(), Default::default()));
            frame(app, ctx, vec![], [925., 560.]);
            app.dialog = None;
            for page in preferences::Page::ALL {
                app.dialog = Some(Dialog::Settings(Box::new(preferences::Editor::fixture(
                    &saved, page,
                ))));
                frame(app, ctx, vec![], [1366., 768.]);
                frame(app, ctx, vec![], [925., 560.]);
                app.dialog = None;
            }
            for dialog in [
                Dialog::Help(keys::help(&saved.desktop)),
                Dialog::Statistics(Default::default()),
                Dialog::Automation(Box::new(automation::Editor::new(&saved.automation))),
                Dialog::Completion(Default::default()),
                Dialog::Welcome(Box::new(welcome::Setup::new(&saved))),
            ] {
                app.dialog = Some(dialog);
                frame(app, ctx, vec![], [1366., 768.]);
                frame(app, ctx, vec![], [925., 560.]);
                app.dialog = None;
            }
            app.grabber.open = true;
            frame(app, ctx, vec![], [1366., 768.]);
            frame(app, ctx, vec![], [925., 560.]);
            app.grabber.open = false;
            if code == "en-XA" {
                assert!(
                    history::headers()
                        .iter()
                        .all(|label| label.starts_with('['))
                );
                assert!(tr("Queues and schedules").starts_with('['));
                assert!(storage_message().starts_with('['));
                assert!(tr("Verify checksum").ends_with(']'));
            }
        }
    });
}

#[test]
fn statistics_groups_history_without_url_secrets() {
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        queue
            .enqueue("https://example.org/a.pdf", dir, true, Default::default())
            .unwrap();
        statistics::check_summary(queue.snapshot().0);
        app.dialog = Some(Dialog::Statistics(Default::default()));
        for _ in 0..3 {
            frame(app, ctx, vec![], [925., 560.]);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(app.dialog, Some(Dialog::Statistics(_))));
    });
}

#[test]
fn job_connection_settings_are_optional_and_do_not_follow_sftp() {
    let empty = Access::default().network(false, 0);
    assert!(empty.connect_seconds.is_none() && empty.proxy.is_none());
    let form = Access {
        proxy: " https://proxy.test:8080 ".into(),
        proxy_login: " work ".into(),
        no_proxy: "localhost".into(),
        user_agent: "demo".into(),
        connect_seconds: 60,
        stall_seconds: 120,
        ..Default::default()
    };
    let web = form.network(false, 1024);
    assert_eq!(web.proxy.as_deref(), Some("https://proxy.test:8080"));
    assert_eq!(web.proxy_login.as_deref(), Some("work"));
    assert_eq!(web.no_proxy.as_deref(), Some("localhost"));
    assert_eq!(web.user_agent.as_deref(), Some("demo"));
    assert_eq!(
        (web.connect_seconds, web.stall_seconds),
        (Some(60), Some(120))
    );
    let ssh = form.network(true, 0);
    assert!(
        ssh.proxy.is_none()
            && ssh.proxy_login.is_none()
            && ssh.no_proxy.is_none()
            && ssh.user_agent.is_none()
    );
}

#[test]
fn welcome_saves_once_then_opens_paused_import_review() {
    let legacy: Desktop = serde_json::from_str("{}").unwrap();
    assert!(!legacy.setup_pending);
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let mut settings = queue.snapshot().1;
        assert!(settings.desktop.setup_pending);
        settings.folder = dir.join("Destination");
        let mut setup = welcome::Setup::new(&settings);
        let url = "https://example.org/demo.pdf";
        setup.links = Some(url.into());
        app.dialog = Some(Dialog::Welcome(Box::new(setup)));
        frame(app, ctx, vec![], [925., 560.]);
        let Some(Dialog::Welcome(form)) = &app.dialog else {
            panic!("missing setup")
        };
        app.pending = Some(form.save(&queue, &settings));
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.pending.is_some() {
            app.poll_command(ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(matches!(&app.dialog,Some(Dialog::Add{links,later:true,..}) if links==url));
        let (jobs, saved, _) = queue.snapshot();
        assert!(jobs.is_empty());
        assert!(!saved.desktop.setup_pending);
        assert_eq!(saved.folder, fs::canonicalize(&settings.folder).unwrap());
    });
}

#[test]
fn edit_http_settings_keeps_live_rate_and_rejects_invalid_or_running_changes() {
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let mut options = queue::JobOptions {
            connections: Some(6),
            priority: 3,
            ..Default::default()
        };
        options.network.connect_seconds = Some(55);
        let id = queue
            .enqueue("http://example.org/file", dir, true, options)
            .unwrap()
            .remove(0);
        let original = queue.snapshot().0.remove(0);
        assert!(queue::can_edit_http(&original));
        let mut access = Access::from_job(&original);
        assert_eq!(access.connections(), Some(6));
        assert_eq!(access.connect_seconds, 55);
        access.connections = 16;
        access.stall_seconds = 77;
        let mut network = access.network(false, 0);
        network.accept = Some("application/pdf".into());
        network.accept_language = Some("en-GB".into());
        app.dialog = Some(Dialog::HttpSettings(id.clone(), 7, Box::new(access)));
        frame(app, ctx, vec![], [925., 560.]);
        queue.speed(Some(id.clone()), 128).unwrap();
        let edit = |priority, connections, net| {
            queue
                .request_http_settings(id.clone(), priority, connections, net)
                .recv()
                .unwrap()
        };
        assert!(edit(11, Some(16), network.clone()).is_err());
        assert!(edit(7, Some(33), network.clone()).is_err());
        network.login = Some("site".into());
        assert!(edit(7, Some(16), network.clone()).is_err());
        network.login = None;
        network.proxy = Some("http://user:pass@proxy.test".into());
        assert!(edit(7, Some(16), network.clone()).is_err());
        let before = queue.snapshot().0.remove(0);
        assert_eq!(
            (before.options.priority, before.options.connections),
            (3, Some(6))
        );
        network.proxy = None;
        network.pac = Some("function FindProxyForURL(url,host){ return 'DIRECT'; }".into());
        edit(7, Some(16), network.clone()).unwrap();
        let saved = queue.snapshot().0.remove(0);
        assert_eq!(saved.status, Status::Paused);
        let saved_access = Access::from_job(&saved);
        assert_eq!(saved_access.network(false, 0).pac, network.pac);
        assert_eq!(saved_access.network(false, 0).accept, network.accept);
        assert_eq!(
            saved_access.network(false, 0).accept_language,
            network.accept_language
        );
        assert!(saved_access.network(true, 0).accept.is_none());
        assert!(saved_access.network(true, 0).pac.is_none());
        assert_eq!(
            (saved.options.priority, saved.options.connections),
            (7, Some(16))
        );
        assert_eq!(saved.options.network.limit, 128 * 1024);
        assert_eq!(saved.options.network.stall_seconds, Some(77));
        queue
            .action(std::slice::from_ref(&id), Action::Resume)
            .unwrap();
        assert!(edit(1, None, network).is_err());
    });
}

#[test]
fn detailed_history_keeps_sort_within_groups_and_omits_signed_queries() {
    use queue::desktop::{HistoryGroup, HistoryOptions};
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let config = serde_json::from_value(serde_json::json!({
            "queues":{"Books":{"active":1,"fifo":false}},
            "categories":[{"name":"Reading","extensions":["pdf"],"queue":"Books"}]
        }))
        .unwrap();
        queue.automation(config).unwrap();
        for (name, priority) in [("z.zip", 2), ("a.pdf", 1), ("b.pdf", 5), ("c.zip", 7)] {
            queue
                .enqueue(
                    &format!("https://example.org/{name}?private=secret"),
                    dir,
                    true,
                    queue::JobOptions {
                        priority,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let (jobs, mut settings, _) = queue.snapshot();
        settings.desktop.history = HistoryOptions {
            group: HistoryGroup::Queue,
            queue: false,
            category: true,
            priority: true,
            received: true,
            limit: true,
            folder: true,
            site: true,
            added: true,
            finished: true,
            description: true,
            ..Default::default()
        };
        queue
            .request_settings(
                dir.into(),
                settings.active,
                settings.connections,
                false,
                settings.automation.limits,
                settings.desktop.clone(),
            )
            .recv()
            .unwrap()
            .unwrap();
        assert!(
            history::widths(settings.desktop.history)
                .iter()
                .all(|&w| w > 0.)
        );
        assert_eq!(
            history::widths(Default::default())
                .iter()
                .filter(|&&w| w > 0.)
                .count(),
            6
        );
        app.sort = Some((8, true));
        frame(app, ctx, vec![], [1800., 768.]);
        let sort = app.sort;
        let mut rows = |query: &str| app.history.rows(&jobs, Filter::All, query, sort);
        assert_eq!(rows("").as_slice(), [2, 1, 3, 0]);
        assert_eq!(rows("READING").as_slice(), [2, 1]);
        assert_eq!(rows("books").as_slice(), [2, 1]);
        assert!(rows("secret").is_empty());
        frame(app, ctx, vec![], [925., 560.]);
    });
}

#[test]
fn history_views_restore_column_order_grouping_and_default_sort() {
    use queue::desktop::{HistoryGroup, HistoryOptions};
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        for (site, description) in [("b", "Notes"), ("a", "Receipts"), ("b", "Invoices")] {
            queue
                .enqueue(
                    &format!("https://{site}.example.org/{description}.pdf?key=private"),
                    dir,
                    true,
                    queue::JobOptions {
                        description: description.to_string(),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let (jobs, mut settings, _) = queue.snapshot();
        assert!(
            jobs.iter()
                .all(|j| j.added_at.is_some() && j.completed_at.is_none())
        );
        let mut layout = HistoryOptions {
            group: HistoryGroup::Site,
            description: true,
            added: true,
            finished: true,
            sort: Some((13, false)),
            ..Default::default()
        };
        layout.order.exchange(0, 12);
        settings
            .desktop
            .history_views
            .insert("paused".into(), layout);
        queue
            .request_settings(
                dir.to_owned(),
                settings.active,
                settings.connections,
                false,
                settings.automation.limits,
                settings.desktop,
            )
            .recv()
            .unwrap()
            .unwrap();
        let stored = queue.snapshot().1.desktop;
        let stored: queue::desktop::Desktop =
            serde_json::from_value(serde_json::to_value(stored).unwrap()).unwrap();
        let order = stored.history_views["paused"].order.indices();
        assert_eq!([order[0], order[12]], [12, 0]);
        assert!(history::widths(layout)[12] > 0.);
        for _ in 0..2 {
            app.filter = Filter::Paused;
            frame(app, ctx, vec![], [925., 560.]);
            assert_eq!(app.sort, Some((13, false)));
            assert_eq!(app.history.group, HistoryGroup::Site);
            assert_eq!(
                app.history
                    .rows(&jobs, Filter::Paused, "", app.sort)
                    .as_slice(),
                [1, 2, 0]
            );
            assert_eq!(
                app.history
                    .rows(&jobs, Filter::Paused, "invoices", app.sort)
                    .as_slice(),
                [2]
            );
            app.filter = Filter::All;
            frame(app, ctx, vec![], [1366., 768.]);
            assert!(app.sort.is_none());
            assert_eq!(app.history.group, HistoryGroup::None);
        }
        let mut job = jobs[0].clone();
        job.url = "https://u:p@[::1]:8443/secret?private=1".into();
        assert_eq!(history::site(&job), "[::1]:8443");
        let mut legacy = serde_json::to_value(job).unwrap();
        legacy.as_object_mut().unwrap().remove("added_at");
        legacy["options"]
            .as_object_mut()
            .unwrap()
            .remove("description");
        let job: Job = serde_json::from_value(legacy).unwrap();
        assert!(job.added_at.is_none() && job.options.description.is_empty());
    });
}

#[test]
fn stored_history_layout_with_invalid_indices_resets_safely() {
    let settings: queue::desktop::HistoryOptions = serde_json::from_value(serde_json::json!({
        "order": [14,14,255,1,2,3,4,5,6,7,8,9,10,11,12,13], "sort":[1000,true]
    }))
    .unwrap();
    assert_eq!(settings.order.indices(), std::array::from_fn(|i| i));
    let mut desktop = queue::desktop::Desktop {
        history: settings,
        ..Default::default()
    };
    let mut output = Context::default().run_ui(RawInput::default(), |ui| {
        history::editor(ui, &mut desktop, Filter::All);
    });
    output.textures_delta.clear();
    assert_eq!(desktop.history.sort, None);
}

#[test]
fn keyboard_traverses_virtual_rows_and_only_extends_visible_selection() {
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let urls = (0..100)
            .map(|n| format!("https://example.org/file-{n:02}.zip"))
            .collect::<Vec<_>>()
            .join("\n");
        let ids = queue.enqueue(&urls, dir, true, Default::default()).unwrap();
        let size = [925., 560.];
        frame(app, ctx, vec![], size);
        let press = |app: &mut Drift, key, modifiers| {
            frame(
                app,
                ctx,
                vec![Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    physical_key: None,
                }],
                size,
            );
        };
        press(app, Key::ArrowDown, Modifiers::NONE);
        assert_eq!(*app.selection.ids(), HashSet::from([ids[99].clone()]));
        press(app, Key::ArrowDown, Modifiers::SHIFT);
        press(app, Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(app.selection.ids().len(), 3);
        press(app, Key::ArrowUp, Modifiers::SHIFT);
        assert_eq!(
            *app.selection.ids(),
            HashSet::from([ids[99].clone(), ids[98].clone()])
        );
        press(app, Key::End, Modifiers::NONE);
        assert_eq!(*app.selection.ids(), HashSet::from([ids[0].clone()]));
        assert!(app.navigation.offset > 0.);
        press(app, Key::PageUp, Modifiers::NONE);
        assert!(!app.selection.ids().contains(&ids[0]));
        press(app, Key::PageDown, Modifiers::NONE);
        assert!(app.selection.ids().contains(&ids[0]));
        press(app, Key::Home, Modifiers::NONE);
        assert_eq!(app.first_row.as_deref(), Some("file-99.zip"));
        assert_eq!(*app.selection.ids(), HashSet::from([ids[99].clone()]));
        app.search = "file-1".into();
        press(app, Key::ArrowDown, Modifiers::SHIFT);
        assert_eq!(*app.selection.ids(), HashSet::from([ids[19].clone()]));
        press(app, Key::F2, Modifiers::NONE);
        assert!(
            matches!(&app.dialog,Some(Dialog::Rename(id,name)) if id==&ids[19] && name=="file-19.zip")
        );
    });
}

#[test]
fn keyboard_add_batch_toggle_and_confirm_removal() {
    let size = [925., 560.];
    let key = |key, modifiers| Event::Key {
        key,
        modifiers,
        pressed: true,
        repeat: false,
        physical_key: None,
    };
    let links = "https://example.org/a.zip\nhttps://example.org/b.zip";
    for events in [
        vec![key(Key::N, Modifiers::COMMAND)],
        vec![key(Key::V, Modifiers::COMMAND | Modifiers::SHIFT)],
        vec![Event::Paste(links.into())],
    ] {
        with_desktop(|app, ctx, _| {
            frame(app, ctx, vec![], size);
            frame(app, ctx, events, size);
            assert!(matches!(app.dialog, Some(Dialog::Add { .. })));
            if matches!(&app.dialog,Some(Dialog::Add{links,..}) if links.is_empty()) {
                frame(app, ctx, vec![Event::Paste(links.into())], size);
            }
            assert!(matches!(&app.dialog,Some(Dialog::Add{links: text,..}) if text == links));
        });
    }
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let ids = queue
            .enqueue("https://example.org/a.zip", dir, true, Default::default())
            .unwrap();
        frame(app, ctx, vec![], size);
        frame(app, ctx, vec![key(Key::ArrowDown, Modifiers::NONE)], size);
        for expected in [Status::Queued, Status::Paused] {
            frame(app, ctx, vec![key(Key::Space, Modifiers::NONE)], size);
            frame(
                app,
                ctx,
                vec![Event::Key {
                    key: Key::Space,
                    modifiers: Modifiers::NONE,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                }],
                size,
            );
            let start = Instant::now();
            while app.pending.is_some() {
                assert!(start.elapsed().as_secs() < 5);
                frame(app, ctx, vec![], size);
            }
            assert_eq!(queue.snapshot().0[0].status, expected);
        }
        frame(app, ctx, vec![key(Key::Delete, Modifiers::NONE)], size);
        assert!(matches!(&app.dialog,Some(Dialog::Remove(list)) if *list == ids));
        assert_eq!(queue.snapshot().0.len(), 1);
    });
}

#[test]
fn appearance_survives_system_and_monitor_changes() {
    use queue::desktop::Theme;
    with_desktop(|app, ctx, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        let address = "https://example.org/data-2026.pdf?file=abc";
        queue
            .enqueue(address, dir, true, Default::default())
            .unwrap();
        let (_, mut settings, _) = queue.snapshot();
        for (theme, zoom, language) in [
            (Theme::Dark, 100, "en"),
            (Theme::System, 100, "en"),
            (Theme::Light, 125, "he"),
            (Theme::Contrast, 150, "ar"),
            (Theme::System, 200, "ur"),
            (Theme::System, 100, "en"),
        ] {
            settings.desktop.theme = theme;
            settings.desktop.zoom = zoom;
            settings.desktop.language = language.into();
            queue
                .request_settings(
                    dir.into(),
                    settings.active,
                    settings.connections,
                    false,
                    settings.automation.limits,
                    settings.desktop.clone(),
                )
                .recv()
                .unwrap()
                .unwrap();
            for (native, system) in [
                (1., egui::Theme::Dark),
                (1.25, egui::Theme::Light),
                (1.5, egui::Theme::Dark),
                (2., egui::Theme::Light),
                (1., egui::Theme::Dark),
            ] {
                let input = || {
                    let mut raw = RawInput {
                        system_theme: Some(system),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1024., 660.),
                        )),
                        ..Default::default()
                    };
                    raw.viewports
                        .get_mut(&raw.viewport_id)
                        .unwrap()
                        .native_pixels_per_point = Some(native);
                    raw
                };
                // Egui applies a requested zoom on the next frame.
                ctx.run_ui(input(), |ui| app.render(ui))
                    .textures_delta
                    .clear();
                let mut out = ctx.run_ui(input(), |ui| app.render(ui));
                out.textures_delta.clear();
                assert_eq!(out.pixels_per_point, native * f32::from(zoom) / 100.);
                let palette = Palette::new(&settings.desktop, system == egui::Theme::Light);
                let preference = ctx.options(|o| o.theme_preference);
                assert_eq!(
                    preference == egui::ThemePreference::System,
                    theme == Theme::System
                );
                let visuals = &ctx.global_style().visuals;
                assert_eq!(visuals.panel_fill, palette.bg, "{theme:?} with {system:?}");
                assert_eq!(visuals.override_text_color, Some(palette.text));
                assert_eq!(visuals.dark_mode, palette.ink != Color32::WHITE);
                if theme == Theme::Contrast {
                    assert_eq!(visuals.widgets.inactive.bg_stroke.color, Color32::WHITE);
                }
                let brand = out
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == "Drift" => {
                            Some(text.pos.x)
                        }
                        _ => None,
                    })
                    .expect("visible library title");
                assert_eq!(brand > 512., language != "en");
                assert!(!ctx.tessellate(out.shapes, out.pixels_per_point).is_empty());
            }
            let jobs = queue.snapshot().0;
            assert_eq!(jobs[0].url, address);
            assert_eq!(jobs[0].name, "data-2026.pdf");
        }
    });
}

#[test]
fn progress_label_stays_outside_the_accent_bar() {
    for code in locale::tags() {
        let ctx = Context::default();
        locale::select(&ctx, code, &mut None);
        for rtl in [false, true] {
            for (received, total, expected) in [
                (0, 100, "0"),
                (29, 100, "29"),
                (50, 100, "50"),
                (u64::MAX - 1, u64::MAX, "99"),
                (u64::MAX, u64::MAX, "100"),
            ] {
                let expected = display::percent(expected.to_string());
                let colors = Palette::new(&Desktop::default(), false);
                colors.apply(&ctx);
                let mut cell = egui::Rect::NOTHING;
                let mut out = ctx.run_ui(RawInput::default(), |ui| {
                    let size = egui::vec2(113., 25.);
                    let layout = if rtl {
                        egui::Layout::right_to_left(egui::Align::Center)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.allocate_ui_with_layout(size, layout, |ui| {
                        cell = ui.max_rect();
                        progress_cell(ui, size, received, total, colors);
                    });
                });
                out.textures_delta.clear();
                let label = out
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == expected => {
                            Some(t.galley.rect.translate(t.pos.to_vec2()))
                        }
                        _ => None,
                    })
                    .expect("visible, correctly rounded progress");
                let bar = out
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(r) if r.fill == colors.accent => Some(r.rect),
                        _ => None,
                    })
                    .expect("visible progress meter");
                assert!(cell.expand(1.).contains_rect(label), "{cell:?} {label:?}");
                assert!(cell.expand(1.).contains_rect(bar), "{cell:?} {bar:?}");
                assert!(!bar.intersects(label), "{bar:?} overlaps {label:?}");
            }
        }
    }
}

#[test]
fn action_bar_cache_tracks_selection_filters_order_and_new_events() {
    use std::rc::Rc;
    use std::sync::Arc;
    with_desktop(|app, _, dir| {
        let ids = app
            .queue
            .as_ref()
            .unwrap()
            .enqueue(
                "https://example.org/one.zip\nhttps://example.org/two.zip",
                dir,
                true,
                Default::default(),
            )
            .unwrap();
        let mut event = app.events.as_ref().unwrap().borrow().clone();
        app.history.update(&event, &None);
        let jobs = &event.jobs;
        let rows = app.history.rows(jobs, Filter::All, "", None);
        app.selection.edit().extend(ids.iter().cloned());
        let all = app.selection.visible(jobs, &rows);
        assert_eq!(all.indices, [1, 0]);
        assert_eq!(all.statuses, [Status::Paused]);
        assert!(Rc::ptr_eq(&all, &app.selection.visible(jobs, &rows)));
        app.selection.edit().remove(&ids[0]);
        assert_eq!(app.selection.visible(jobs, &rows).indices, [1]);
        let filtered = app.history.rows(jobs, Filter::All, "one.zip", None);
        assert!(app.selection.visible(jobs, &filtered).indices.is_empty());
        app.selection.edit().insert(ids[0].clone());
        let sorted = app.history.rows(jobs, Filter::All, "", Some((0, false)));
        assert_eq!(app.selection.visible(jobs, &sorted).indices, [0, 1]);
        let mut changed = jobs.clone();
        changed[1].status = Status::Completed;
        event = Arc::new(queue::EngineEvent {
            jobs: changed,
            settings: event.settings.clone(),
            segments: Default::default(),
            error: String::new(),
        });
        app.history.update(&event, &None);
        let next = app
            .history
            .rows(&event.jobs, Filter::All, "", Some((0, false)));
        let selected = app.selection.visible(&event.jobs, &next);
        assert_eq!(selected.statuses, [Status::Paused, Status::Completed]);
    });
}
