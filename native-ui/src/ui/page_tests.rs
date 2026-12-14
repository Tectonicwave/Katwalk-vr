use super::*;

#[test]
fn render_all_pages_across_window_sizes() {
    let ctx = egui::Context::default();
    let path = std::env::temp_dir().join(format!("katwalk-page-test-{}", std::process::id()));

    assert!(!path.exists());

    let mut activity = activity::Activity::load(path.clone());
    activity.profile.name = "Test walker".into();
    activity.sessions.push(activity::Session {
        start: 1796653910,
        end: 1796654012,
        day: activity::today(),
        game: "A VR game".into(),
        seconds: 35.0,
        steps: 40.0,
        distance_km: None,
        calories_kcal: None,
        method: activity::FitnessMethod::LegacyCadence,
    });

    let mut app = KatwalkApp::new(
        &ctx,
        AppDependencies {
            store: Arc::new(RwLock::new(Store::default())),
            games: Vec::new(),
            state: Arc::new(RwLock::new(LiveState::default())),
            active_custom_game: Arc::new(RwLock::new(None)),
            recenter: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            restart: Arc::new(AtomicBool::new(false)),
            calibration: Arc::new(Mutex::new(calibration::Capture::default())),
            fitness_journal: Arc::new(fitness_journal::FitnessJournal::new(activity)),
        },
    );
    assert_recenter_acknowledgement(&mut app);

    app.custom_games = vec![
        CustomGame {
            id: "custom:example".into(),
            name: "A VR game with an unusually long name to verify clipping".into(),
            exe: "/test/game".into(),
        },
        CustomGame {
            id: "custom:second".into(),
            name: "Another game".into(),
            exe: "/test/second".into(),
        },
    ];
    let offline = LiveState::default();
    let connected = LiveState {
        connected: true,
        left_ready: true,
        right_ready: true,
        heading: 45.0,
        hmd_yaw: Some(30.0),
        battery: Some(92),
        left_battery: Some(81),
        right_battery: Some(12),
        cadence_spm: 110,
        moving: true,
        stick: [0.25, 0.6],
        game_appid: Some("custom:example".into()),
        game_name: Some(app.custom_games[0].name.clone()),
        ..LiveState::default()
    };

    #[derive(Clone, Copy, Debug)]
    enum LayoutScenario {
        Dashboard,
        Profile(usize),
        Community,
        Device,
        Calibration,
        Tuning(usize),
        Games,
        Vr,
    }

    let scenarios = [
        (LayoutScenario::Dashboard, &connected),
        (LayoutScenario::Profile(0), &offline),
        (LayoutScenario::Profile(1), &offline),
        (LayoutScenario::Profile(2), &offline),
        (LayoutScenario::Profile(3), &offline),
        (LayoutScenario::Profile(4), &offline),
        (LayoutScenario::Community, &offline),
        (LayoutScenario::Device, &connected),
        (LayoutScenario::Device, &offline),
        (LayoutScenario::Vr, &offline),
        (LayoutScenario::Calibration, &offline),
        (LayoutScenario::Tuning(TUNING_PACE), &connected),
        (LayoutScenario::Tuning(TUNING_DIRECTION), &connected),
        (LayoutScenario::Tuning(TUNING_RESPONSE), &connected),
        (LayoutScenario::Tuning(TUNING_CRUISE), &connected),
        (LayoutScenario::Tuning(TUNING_VIBRATION), &connected),
        (LayoutScenario::Games, &connected),
    ];

    for width in [640.0_f32, 930.0, 1400.0] {
        for (mode, (scenario, live)) in scenarios.iter().copied().enumerate() {
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 650.0),
                    )),
                    ..Default::default()
                };
                let output = ctx.run_ui(input, |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt((mode, width as u32))
                            .show(ui, |ui| {
                                let available = ui.available_width();
                                ui.set_min_width(available);

                                match scenario {
                                    LayoutScenario::Dashboard => app.dashboard_page(ui, live, &ctx),
                                    LayoutScenario::Community => app.profile_ui.show(ui),
                                    LayoutScenario::Profile(profile_mode) => {
                                        app.profile_mode = profile_mode;
                                        app.user_profile_page(ui);
                                    }
                                    LayoutScenario::Device => app.device_page(ui, live),
                                    LayoutScenario::Calibration => {
                                        app.settings_mode = 0;
                                        app.settings_page(ui, live, 0.0);
                                    }
                                    LayoutScenario::Tuning(tab) => {
                                        app.settings_mode = 1;
                                        app.tuning_tab = tab;
                                        app.settings_game = Some("custom:example".into());
                                        app.settings_page(ui, live, 0.0);
                                    }
                                    LayoutScenario::Games => app.games_page(ui, live),
                                    LayoutScenario::Vr => app.vr_ui.show(ui, live),
                                }

                                assert!(
                                    ui.min_rect().width() <= available + 2.0,
                                    "page {scenario:?}, available {available}, actual {}",
                                    ui.min_rect().width()
                                );
                            });
                    });
                });
                output.drop_without_applying_deltas();
            }
        }
    }

    app.notice_until = 0.0;
    for (w, h) in [
        (900.0, 600.0),
        (900.0, 710.0),
        (1180.0, 780.0),
        (1400.0, 900.0),
        (3440.0, 1440.0),
    ] {
        for live in [&offline, &connected] {
            for page in [
                Page::Live,
                Page::Device,
                Page::Games,
                Page::Settings,
                Page::Vr,
                Page::Profile,
                Page::Community,
            ] {
                app.page = page;
                app.settings_mode = 1;
                app.tuning_tab = TUNING_PACE;
                app.profile_mode = 0;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(w, h),
                        )),
                        ..Default::default()
                    };
                    let output = ctx.run_ui(input, |root| app.render_shell(root, live, 10.0));
                    output.drop_without_applying_deltas();
                }
            }
        }
    }

    assert!(!path.exists());
}

fn assert_recenter_acknowledgement(app: &mut KatwalkApp) {
    // The UI must wait for runtime acknowledgement, not optimistically zero.
    let mut acknowledged = LiveState {
        connected: true,
        heading: -73.0,
        ..Default::default()
    };
    app.request_recenter(&acknowledged, 0.0);

    assert!(app.recenter.load(Ordering::Acquire));

    app.check_recenter(&acknowledged, 0.1);

    assert!(app.recenter_pending.is_some());
    assert_eq!(acknowledged.body_relative(), Some(-73.0));

    app.recenter.store(false, Ordering::Release);
    acknowledged.recenter_seq = 1;
    acknowledged.cal_offset = -73.0;
    app.check_recenter(&acknowledged, 0.2);

    assert!(app.recenter_pending.is_none());
    assert_eq!(acknowledged.body_relative(), Some(0.0));
    assert_eq!(app.notice, "Body recentered · headset not tracked");
}
