use super::*;

impl SensorSession {
    pub(super) fn process_motion<W: Write>(
        &mut self,
        file: &mut W,
        sample_now: Instant,
        quat: [f64; 4],
        physical_recenter: bool,
        services: &RuntimeServices,
    ) -> ControlFlow<()> {
        let params = services
            .store
            .read()
            .map(|s| s.effective(self.active_game.as_deref()))
            .unwrap_or_default();
        let sample = self.sample_at(sample_now, quat);
        let left_ready = sample.fresh_left;
        let right_ready = sample.fresh_right;
        let gait_contact = [
            left_ready && self.left_shoe.contact_reports >= CONTACT_CONFIRM_REPORTS,
            right_ready && self.right_shoe.contact_reports >= CONTACT_CONFIRM_REPORTS,
        ];
        let muted = self.observe_calibration(sample, gait_contact, services.calibration);
        if muted {
            services.output.neutral();
        }

        if !valid_quaternion(quat) {
            self.phase = ReceiverPhase::InvalidOrientation;
            self.reset_motion_epoch(file, sample_now, services);

            if let Ok(mut live) = services.state.write() {
                live.clear_sensor_display(
                    ReceiverPhase::InvalidOrientation,
                    "Invalid direction sensor orientation",
                    self.fitness_observer.telemetry(),
                );
                sync_haptics(&mut live, &self.walking_haptics);
                services.publish(&live, true);
            }

            return ControlFlow::Break(());
        }
        // Only valid direction reports renew orientation freshness; shoe
        // reports reuse it.
        if !left_ready && !right_ready {
            self.model.reset_motion();
        }

        // Responsive contact requires consecutive valid, non-idle reports,
        // independently of the legacy confidence filter.
        let motion_sample = if movement::PaceModel::from_param(params.pace_model).is_driven() {
            Sample {
                gl: gait_contact[0],
                gr: gait_contact[1],
                ..sample
            }
        } else {
            sample
        };
        self.model.update_at(&motion_sample, &params);
        self.motion_rate.observe(sample_now);
        let hmd = if self.replay_mode {
            self.replay_hmd.flatten()
        } else {
            self.hmd_reader.poll_paths(
                Path::new(POSE_OPENXR_PATH),
                Path::new(POSE_OPENVR_PATH),
                sample_now,
            )
        };
        // Starting calibration can race with motion processing after the
        // capture observation. Serialize the final output decision with
        // begin/cancel/finish, and keep a report muted if either check saw
        // an active capture.
        let capture = services.calibration.lock();
        let muted = muted || capture.as_ref().map_or(true, |c| c.run.is_some());
        self.calibration_muted |= muted;
        self.walking_haptics.observe(
            file,
            &sample,
            haptics::level(params.walking_vibration),
            params.deadzone,
            muted,
        );
        if services.recorder.is_some() && self.recorded_hmd != Some(hmd) {
            self.recorded_hmd = Some(hmd);
            services.record(sample_now, replay::InputEvent::Hmd { yaw: hmd });
        }
        let ui_pending = services.recenter.load(Ordering::Acquire);
        let runtime_recenter =
            self.runtime_recenter_request(muted, hmd, Path::new("/tmp/katwalk/recenter"));
        let recentered = self.apply_recenter(
            physical_recenter,
            muted,
            hmd,
            services.recenter,
            runtime_recenter,
        );
        if recentered && !physical_recenter {
            if ui_pending {
                services.record(
                    sample_now,
                    replay::InputEvent::Recenter {
                        source: replay::RecenterSource::Ui,
                    },
                );
            } else if runtime_recenter {
                services.record(
                    sample_now,
                    replay::InputEvent::Recenter {
                        source: replay::RecenterSource::Xr,
                    },
                );
            }
        }

        let movement_muted = muted || (!left_ready && !right_ready);
        let (stick_x, stick_y) = if movement_muted {
            (0.0, 0.0)
        } else {
            self.model.stick_for_game(hmd.map(f64::from), &params)
        };

        if movement_muted {
            services.output.neutral();
        } else {
            let expires = motion_expiry(
                &self.sensor_rates,
                sample_now,
                self.last_body,
                [
                    (left_ready, self.left_shoe.last_report),
                    (right_ready, self.right_shoe.last_report),
                ],
            );
            services.output.submit(MotionTarget {
                at: sample_now,
                expires,
                x: stick_x,
                y: stick_y,
                sprint: self.model.sprinting,
                refresh_hz: params.refresh_hz(),
            });
        }
        drop(capture);

        // The shared LiveState is a display snapshot, not an input to the
        // movement model, calibration, output mailbox or fitness journal.
        // Keep safety/UI transitions immediate, including the updater's motion
        // gate. Build the expensive snapshot only at display cadence otherwise.
        let Ok(mut shared) = services.state.write() else {
            return ControlFlow::Continue(());
        };
        let flags = MotionDisplayFlags {
            ready: [left_ready, right_ready],
            moving: self.model.moving,
            sprinting: self.model.sprinting,
            neutral: stick_x as f32 == 0.0 && stick_y as f32 == 0.0,
            hmd_available: hmd.is_some(),
        };
        let haptics_changed = sync_haptics(&mut shared, &self.walking_haptics);
        let urgent =
            recentered || haptics_changed || flags.changed(&shared) || shared.params != params;
        if !display_due(self.last_display, sample_now, urgent) {
            return ControlFlow::Continue(());
        }

        let live = LiveState {
            connected: true,
            status: "Streaming".into(),
            phase: self.phase,
            speed: self.model.out_speed,
            heading: self.model.heading,
            direction: self.model.direction,
            cadence_spm: (self.model.cadence * 60.0).round() as u32,
            fitness: self.fitness_observer.telemetry(),
            sensor_rate_hz: self.sensor_rates.snapshot(sample_now),
            motion_rate_hz: self.motion_rate.hz(sample_now),
            output_rate_hz: services.output.hz(),
            moving: self.model.moving,
            sprinting: self.model.sprinting,
            foot_l: self.left_shoe.position.unwrap_or((0, 0)).into(),
            foot_r: self.right_shoe.position.unwrap_or((0, 0)).into(),
            grounded_l: motion_sample.gl,
            grounded_r: motion_sample.gr,
            battery: self.batteries[0],
            fw: self.direction_firmware,
            left_battery: self.batteries[1],
            right_battery: self.batteries[2],
            battery_estimates: self.battery_estimates,
            left_ready,
            right_ready,
            hr: None,
            hmd_yaw: hmd,
            stick: [stick_x as f32, stick_y as f32],
            recenter_seq: self.model.recenter_seq,
            cal_offset: self.model.cal_heading,
            cal_hmd_offset: self.model.cal_hmd,
            haptics_supported: self.walking_haptics.supported(),
            haptics_level: self.walking_haptics.active_level(),
            haptics_error: shared.haptics_error.clone(),
            game_appid: self.active_game.clone(),
            game_name: self.game_name(services.games),
            params,
        };

        *shared = live;
        self.last_display = Some(sample_now);
        services.publish(&shared, urgent);
        ControlFlow::Continue(())
    }

    pub(super) fn apply_recenter(
        &mut self,
        physical_recenter: bool,
        muted: bool,
        hmd: Option<f32>,
        recenter: &AtomicBool,
        runtime_recenter: bool,
    ) -> bool {
        let ui_recenter = !muted && recenter.swap(false, Ordering::AcqRel);
        let recentered = !muted && (physical_recenter || ui_recenter || runtime_recenter);

        if recentered {
            let source = if physical_recenter {
                "physical button"
            } else if ui_recenter {
                "UI"
            } else {
                "OpenXR"
            };
            self.model.recenter(hmd.map(f64::from));
            eprintln!(
                "Recenter acknowledged ({source}): sequence {}, body {:.2}°, headset {:?}",
                self.model.recenter_seq, self.model.cal_heading, self.model.cal_hmd
            );
        }

        recentered
    }

    pub(super) fn disconnect<W: Write>(
        &mut self,
        file: &mut W,
        reason: &str,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.walking_haptics.disconnect(file, now);
        self.fitness_observer.finish(services.fitness);
        services.output.neutral();

        self.body_quat = None;
        self.left_shoe = ShoeReading::default();
        self.right_shoe = ShoeReading::default();
        self.optical_quality_supported = false;
        self.fitness_observer.set_supported(false);
        self.fitness_charges = [None; 2];
        self.model.reset_motion();
        self.decoder = None;
        self.sensor_rates = SensorRates::default();
        self.motion_rate = RateMeter::default();
        self.batteries = [None; 3];
        self.battery_estimates = [crate::battery::Estimate::default(); 3];
        for tracker in &mut self.battery_trackers {
            tracker.disconnect();
        }

        self.direction_firmware = None;
        self.phase = ReceiverPhase::Reconnecting;
        if let Ok(mut c) = services.calibration.lock() {
            c.invalidate("Receiver disconnected during calibration.");
        }
        if let Ok(mut live) = services.state.write() {
            let params = live.params.clone();
            let game_appid = live.game_appid.clone();
            let game_name = live.game_name.clone();
            *live = LiveState {
                status: format!("Receiver disconnected ({reason}) · reconnecting"),
                phase: ReceiverPhase::Reconnecting,
                params,
                game_appid,
                game_name,
                fitness: self.fitness_observer.telemetry(),
                recenter_seq: self.model.recenter_seq,
                cal_offset: self.model.cal_heading,
                cal_hmd_offset: self.model.cal_hmd,
                ..LiveState::default()
            };
            services.publish(&live, true);
        }
    }

    pub(super) fn expire_direction_if_due<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        if now.saturating_duration_since(self.last_body)
            > self
                .sensor_rates
                .freshness_window(Role::Direction.index(), now)
            && !matches!(
                self.phase,
                ReceiverPhase::Waiting
                    | ReceiverPhase::InvalidOrientation
                    | ReceiverPhase::Reconnecting
                    | ReceiverPhase::Stopped
            )
        {
            self.phase = ReceiverPhase::Waiting;
            self.reset_motion_epoch(file, now, services);
            for tracker in &mut self.battery_trackers {
                tracker.disconnect();
            }

            if let Ok(mut live) = services.state.write() {
                live.clear_sensor_display(
                    ReceiverPhase::Waiting,
                    "Waiting for sensor signal",
                    self.fitness_observer.telemetry(),
                );
                services.publish(&live, true);
            }
        }
    }

    pub(super) fn finish_iteration<W: Write>(&mut self, file: &mut W, services: &RuntimeServices) {
        let now = Instant::now();
        self.finish_iteration_at(file, now, services);
    }

    pub(super) fn finish_iteration_at<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.expire_direction_if_due(file, now, services);
        self.walking_haptics.tick(file, now);

        if let Ok(mut live) = services.state.write()
            && sync_haptics(&mut live, &self.walking_haptics)
        {
            services.publish(&live, true);
        }
    }

    pub(super) fn shutdown<W: Write>(
        &mut self,
        reader: Option<&mut W>,
        now: Instant,
        mut wait: impl FnMut(Duration),
        services: &RuntimeServices,
    ) {
        self.phase = ReceiverPhase::Stopped;
        self.fitness_observer.finish(services.fitness);
        services.output.neutral();

        if let Ok(mut live) = services.state.write() {
            live.connected = false;
            live.sensor_rate_hz = [0; 3];
            live.motion_rate_hz = 0;
            live.output_rate_hz = 0;
            live.clear_motion_display();
            live.left_ready = false;
            live.right_ready = false;
            live.grounded_l = false;
            live.grounded_r = false;
            live.fitness = self.fitness_observer.telemetry();
            live.phase = ReceiverPhase::Stopped;
            live.status = "Stopping receiver".into();
            services.publish(&live, true);
        }
        if let Some(file) = reader {
            self.walking_haptics.shutdown(file, now);
            let (sleep_result, stop_result) =
                send_shutdown_commands(file, || wait(Duration::from_millis(100)));
            wait(Duration::from_secs(5));

            if let Ok(mut live) = services.state.write() {
                live.connected = false;
                live.output_rate_hz = 0;
                live.status = shutdown_status(&sleep_result, &stop_result);
                sync_haptics(&mut live, &self.walking_haptics);
                services.publish(&live, true);
            }
        } else if let Ok(mut live) = services.state.write() {
            live.connected = false;
            live.output_rate_hz = 0;
            live.status = shutdown_status(
                &Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "receiver was not open; SLEEP was not sent",
                )),
                &Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "receiver was not open; STOP was not sent",
                )),
            );
            sync_haptics(&mut live, &self.walking_haptics);
            services.publish(&live, true);
        }
    }
}
