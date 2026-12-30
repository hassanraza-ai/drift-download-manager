//! Exercise the desktop layout with an isolated queue, no desktop, network or clipboard access.
use super::*;
use egui::{Context, Event, Key, Modifiers, RawInput};
use std::time::Instant;

fn with_desktop(run: impl FnOnce(&mut Drift, &Context, &Path)) {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    let events = queue.subscribe(|| {});
    let ctx = Context::default();
    let mut desktop = Drift::with_services(
        Ok(queue),
        Some(events),
        crate::clipboard::Clipboard::start(false, || {}),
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
        assert_eq!(app.selection.len(), 1);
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
        assert!(matches!(app.dialog, Some(Dialog::Message(_))));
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
        assert_eq!(queue.snapshot().0.len(), 10_000);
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
        app.search = "item-00042".into();
        let start = Instant::now();
        frame(app, ctx, vec![], size);
        let search = start.elapsed();
        assert_eq!(app.first_row.as_deref(), Some("item-00042.bin"));
        eprintln!(
            "10k rows, layout and tessellation: p50 {:?}, p95 {:?}, worst {:?}, search {:?}",
            samples[60], samples[113], samples[119], search
        );
        assert!(samples[113] < Duration::from_secs_f64(1. / 60.));
        assert!(search < Duration::from_millis(100));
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
            app.dialog = None;
            let (jobs, saved, _) = queue.snapshot();
            assert_eq!(saved.desktop.language, code);
            assert_eq!(jobs[0].name, "Settings");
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
