use super::*;

pub(super) struct RuntimeServices<'a> {
    pub(super) state: &'a RwLock<LiveState>,
    pub(super) recenter: &'a AtomicBool,
    pub(super) store: &'a RwLock<Store>,
    pub(super) games: &'a [Game],
    pub(super) calibration: &'a Mutex<Capture>,
    pub(super) output: &'a dyn MotionOutput,
    pub(super) publisher: Option<&'a StatePublisher>,
    pub(super) fitness: Option<&'a crate::fitness_journal::FitnessSink>,
    pub(super) recorder: Option<&'a replay::ReplayRecorder>,
}

impl RuntimeServices<'_> {
    pub(super) fn publish(&self, live: &LiveState, urgent: bool) {
        if let Some(publisher) = self.publisher {
            publisher.submit(live, urgent);
        }
    }

    pub(super) fn record(&self, now: Instant, event: replay::InputEvent) {
        if let Some(recorder) = self.recorder {
            recorder.record(now, event);
        }
    }
}

pub(super) struct SensorSession {
    pub(super) walking_haptics: WalkingHaptics,
    pub(super) active_game: Option<String>,
    pub(super) model: Model,
    pub(super) hmd_reader: VrPoseReaders,
    pub(super) left_shoe: ShoeReading,
    pub(super) right_shoe: ShoeReading,
    pub(super) optical_quality_supported: bool,
    pub(super) fitness_observer: fitness_observer::FitnessObserver,
    pub(super) fitness_charges: [Option<bool>; 2],
    pub(super) batteries: [Option<u8>; 3],
    pub(super) battery_trackers: [crate::battery::Tracker; 3],
    pub(super) battery_estimates: [crate::battery::Estimate; 3],
    pub(super) battery_receiver: Option<String>,
    pub(super) direction_firmware: Option<u8>,
    pub(super) decoder: Option<Decoder>,
    pub(super) last_body: Instant,
    pub(super) phase: ReceiverPhase,
    pub(super) sensor_rates: SensorRates,
    pub(super) motion_rate: RateMeter,
    pub(super) body_quat: Option<[f64; 4]>,
    pub(super) last_display: Option<Instant>,
    pub(super) calibration_muted: bool,
    pub(super) replay_hmd: Option<Option<f32>>,
    pub(super) replay_xr_recenter: bool,
    pub(super) replay_mode: bool,
    pub(super) recorded_hmd: Option<Option<f32>>,
}

impl SensorSession {
    pub(super) fn new() -> Self {
        Self {
            walking_haptics: WalkingHaptics::default(),
            active_game: None,
            model: Model::default(),
            hmd_reader: VrPoseReaders::default(),
            left_shoe: ShoeReading::default(),
            right_shoe: ShoeReading::default(),
            optical_quality_supported: false,
            fitness_observer: fitness_observer::FitnessObserver::default(),
            fitness_charges: [None; 2],
            batteries: [None; 3],
            battery_trackers: std::array::from_fn(|_| Default::default()),
            battery_estimates: [crate::battery::Estimate::default(); 3],
            battery_receiver: None,
            direction_firmware: None,
            decoder: None,
            last_body: Instant::now(),
            phase: ReceiverPhase::Searching,
            sensor_rates: SensorRates::default(),
            motion_rate: RateMeter::default(),
            body_quat: None,
            last_display: None,
            calibration_muted: false,
            replay_hmd: None,
            replay_xr_recenter: false,
            replay_mode: false,
            recorded_hmd: None,
        }
    }

    pub(super) fn attach_receiver<W: Write>(
        &mut self,
        pid: u16,
        serial: &str,
        writer: &mut W,
        now: Instant,
    ) {
        self.battery_receiver = Some(serial.to_owned());
        let optical_quality_supported = pid == 0x2f37;
        self.optical_quality_supported = optical_quality_supported;
        self.fitness_observer
            .set_optical_quality_supported(optical_quality_supported);
        self.fitness_observer
            .set_supported(matches!(pid, 0x2f37 | 0x3f37 | 0x3f12));
        self.fitness_observer.set_identity(pid, serial);
        self.fitness_charges = [None; 2];
        self.walking_haptics = WalkingHaptics::new(&format!("{pid:04X}"), writer, now);
        self.last_body = now;
        self.decoder = Decoder::for_receiver(pid);
        self.phase = ReceiverPhase::Identifying;
    }

    pub(super) fn game_name(&self, games: &[Game]) -> Option<String> {
        self.active_game
            .as_deref()
            .and_then(|id| games.iter().find(|game| game.appid == id))
            .map(|game| game.name.clone())
    }

    pub(super) fn update_game(
        &mut self,
        detected_game: Option<String>,
        services: &RuntimeServices,
    ) {
        if detected_game != self.active_game {
            self.active_game = detected_game;
            if let Ok(mut live) = services.state.write() {
                live.game_appid = self.active_game.clone();
                live.game_name = self.game_name(services.games);
                live.params = services
                    .store
                    .read()
                    .map(|s| s.effective(self.active_game.as_deref()))
                    .unwrap_or_default();
                services.publish(&live, true);
            }
        }
    }

    pub(super) fn process_frame<W: Write>(
        &mut self,
        file: &mut W,
        frame: Frame,
        sample_now: Instant,
        services: &RuntimeServices,
    ) -> ControlFlow<()> {
        // A report can arrive after the adaptive direction deadline but
        // before the poll loop notices it. End the old epoch before accepting
        // this report, especially before a body packet renews last_body.
        if self.body_quat.is_some() {
            self.expire_direction_if_due(file, sample_now, services);
        }
        let motion = match frame {
            Frame::Foot {
                role,
                pos,
                idle,
                optical,
            } => {
                let channel = role.index();
                self.sensor_rates.observe(
                    if role == Role::Left {
                        Role::Left.index()
                    } else {
                        Role::Right.index()
                    },
                    sample_now,
                );
                self.observe_fitness(
                    Some((role, optical.filter(|_| pos.is_some()))),
                    sample_now,
                    services,
                );
                let shoe = if role == Role::Left {
                    &mut self.left_shoe
                } else {
                    &mut self.right_shoe
                };

                shoe.observe(
                    pos,
                    optical_contact_idle(idle, optical, self.optical_quality_supported),
                    sample_now,
                    &self.sensor_rates,
                    channel,
                );

                if pos.is_none() {
                    self.walking_haptics.suspend(file, sample_now);
                }

                // Publish shoe movement immediately without waiting for a direction
                // packet.
                self.body_quat
                    .filter(|_| {
                        sample_now.saturating_duration_since(self.last_body)
                            <= self
                                .sensor_rates
                                .freshness_window(Role::Direction.index(), sample_now)
                    })
                    .map(|quat| (quat, false))
            }
            Frame::Status {
                role,
                battery,
                firmware,
                charging,
                changed,
            } => {
                self.batteries[role.index()] = battery;
                self.battery_estimates[role.index()] =
                    self.battery_trackers[role.index()].observe(sample_now, battery);

                if role == Role::Direction {
                    self.direction_firmware = Some(firmware);
                }
                if changed {
                    self.reset_channel_assignment(file, sample_now, services);
                }
                if let Some(index) = match role {
                    Role::Left => Some(0),
                    Role::Right => Some(1),
                    Role::Direction => None,
                } {
                    let previous = self.fitness_charges[index].replace(charging);
                    if charging && previous != Some(true) {
                        self.fitness_observer.finish(services.fitness);
                    }
                }
                self.observe_fitness(None, sample_now, services);
                if let Ok(mut live) = services.state.write() {
                    live.battery = self.batteries[0];
                    live.fw = self.direction_firmware;
                    live.left_battery = self.batteries[1];
                    live.right_battery = self.batteries[2];
                    live.battery_estimates = self.battery_estimates;
                    if changed {
                        live.connected = false;
                        live.phase = ReceiverPhase::Identifying;
                        live.status = "Identifying sensor channels".into();
                        live.left_ready = false;
                        live.right_ready = false;
                        live.foot_l = [0, 0];
                        live.foot_r = [0, 0];
                        live.grounded_l = false;
                        live.grounded_r = false;
                        live.sensor_rate_hz = [0; 3];
                        live.motion_rate_hz = 0;
                        live.output_rate_hz = 0;
                        live.clear_motion_display();
                    }

                    services.publish(&live, changed);
                }

                None
            }
            Frame::Body {
                quat,
                recenter: physical_recenter,
            } => {
                if valid_quaternion(quat) {
                    self.sensor_rates
                        .observe(Role::Direction.index(), sample_now);
                    self.last_body = sample_now;
                    self.phase = ReceiverPhase::Streaming;
                    self.body_quat = Some(quat);
                } else {
                    self.body_quat = None;
                    self.sensor_rates = SensorRates::default();
                    self.motion_rate = RateMeter::default();
                }

                self.observe_fitness(None, sample_now, services);
                Some((quat, physical_recenter))
            }
            Frame::Other => None,
        };

        if let Some((quat, physical_recenter)) = motion {
            return self.process_motion(file, sample_now, quat, physical_recenter, services);
        }

        ControlFlow::Continue(())
    }

    pub(super) fn observe_fitness(
        &mut self,
        foot: Option<(Role, Option<crate::sensors::OpticalReading>)>,
        at: Instant,
        services: &RuntimeServices,
    ) {
        let body_ready = self.body_quat.is_some()
            && at.saturating_duration_since(self.last_body)
                <= self
                    .sensor_rates
                    .freshness_window(Role::Direction.index(), at);
        self.fitness_observer.observe(
            foot,
            fitness_observer::Observation {
                at,
                body_ready,
                shoe_freshness: [
                    self.sensor_rates.freshness_window(Role::Left.index(), at),
                    self.sensor_rates.freshness_window(Role::Right.index(), at),
                ],
                charges: self.fitness_charges,
                heading: self
                    .body_quat
                    .filter(|_| body_ready)
                    .map(movement::quaternion_heading),
            },
            services.fitness,
        );
        if let Ok(mut live) = services.state.write() {
            live.fitness = self.fitness_observer.telemetry();
        }
    }

    pub(super) fn reset_motion_epoch<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.fitness_observer.finish(services.fitness);
        self.sensor_rates = SensorRates::default();
        self.motion_rate = RateMeter::default();
        self.body_quat = None;
        self.left_shoe = ShoeReading::default();
        self.right_shoe = ShoeReading::default();
        self.walking_haptics.suspend(file, now);
        self.model.reset_motion();
        services.output.neutral();
    }

    pub(super) fn reset_channel_assignment<W: Write>(
        &mut self,
        file: &mut W,
        now: Instant,
        services: &RuntimeServices,
    ) {
        self.reset_motion_epoch(file, now, services);

        if let Ok(mut c) = services.calibration.lock() {
            c.invalidate("Sensor channel assignment changed during calibration. Retry once all sensors are ready.");
        }

        self.phase = ReceiverPhase::Identifying;
    }

    pub(super) fn sample_at(&mut self, sample_now: Instant, quat: [f64; 4]) -> Sample {
        let fresh = |last: Option<Instant>, channel| {
            last.is_some_and(|t| {
                sample_now.saturating_duration_since(t)
                    <= self.sensor_rates.freshness_window(channel, sample_now)
            })
        };
        // An expired reading retains its report timestamp for reacquisition
        // accounting, but it cannot become ready without a new position.
        let left_ready = self.left_shoe.position.is_some()
            && fresh(self.left_shoe.last_report, Role::Left.index());
        let right_ready = self.right_shoe.position.is_some()
            && fresh(self.right_shoe.last_report, Role::Right.index());

        if !left_ready {
            self.left_shoe.expire_measurement();
        }
        if !right_ready {
            self.right_shoe.expire_measurement();
        }

        Sample {
            time: sample_now,
            q: quat,
            left: self.left_shoe.position,
            right: self.right_shoe.position,
            gl: self.left_shoe.grounded,
            gr: self.right_shoe.grounded,
            fresh_left: left_ready,
            fresh_right: right_ready,
        }
    }

    pub(super) fn observe_calibration(
        &mut self,
        sample: Sample,
        gait_contact: [bool; 2],
        calibration: &Mutex<Capture>,
    ) -> bool {
        let muted = calibration
            .lock()
            .map(|mut c| c.observe(sample, gait_contact))
            .unwrap_or(true);
        if self.calibration_muted && !muted {
            // The display model runs during capture, but its speed, cruise,
            // stride and sprint state must never carry into gameplay.
            self.model.reset_motion();
        }
        self.calibration_muted = muted;
        muted
    }

    pub(super) fn runtime_recenter_request(
        &mut self,
        muted: bool,
        hmd: Option<f32>,
        path: &Path,
    ) -> bool {
        if self.replay_mode || self.replay_xr_recenter {
            let consumed = !muted && hmd.is_some() && self.replay_xr_recenter;
            if consumed {
                self.replay_xr_recenter = false;
            }

            return consumed;
        }

        !muted && hmd.is_some() && take_xr_recenter(path)
    }
}
