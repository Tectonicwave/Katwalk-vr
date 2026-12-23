use super::*;

pub(super) const RECEIVER_POLL_PERIOD: Duration = Duration::from_secs(1);
pub(super) const SEAT_KEEPALIVE_PERIOD: Duration = Duration::from_millis(300);
// Bound both report work and interrupted read attempts before returning to
// the outer loop (stop, game selection and receiver maintenance).
pub(super) const RECEIVER_DRAIN_ATTEMPTS: usize = 16;
/// Sleep in bounded slices so shutdown does not wait out protocol setup delays.
pub(super) fn wait_or_stop(stop: &AtomicBool, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(25)));
    }
}

pub(super) struct ReceiverConnection {
    pub(super) last_scan: Instant,
    pub(super) last_poll: Instant,
    pub(super) seat: Option<File>,
    pub(super) last_seat: Instant,
}

impl ReceiverConnection {
    pub(super) fn connect(
        &mut self,
        reader: &mut Option<File>,
        sensors: &mut SensorSession,
        services: &RuntimeServices,
        stop: &AtomicBool,
    ) -> ControlFlow<()> {
        self.last_scan = Instant::now();
        let incompatible_owner = match retired_daemon_running() {
            Ok(running) => running,
            Err(error) => {
                if let Ok(mut live) = services.state.write() {
                    live.connected = false;
                    live.phase = ReceiverPhase::Searching;
                    live.status = format!(
                        "Cannot check for older KatWalk processes · refusing receiver access: {error}"
                    );
                    services.publish(&live, true);
                }

                wait_or_stop(stop, Duration::from_millis(250));

                return ControlFlow::Break(());
            }
        };

        if incompatible_owner {
            if let Ok(mut live) = services.state.write() {
                live.connected = false;
                live.phase = ReceiverPhase::Searching;
                live.status =
                    "An older KatWalk daemon is running · stop it before opening the native app"
                        .into();
                services.publish(&live, true);
            }

            wait_or_stop(stop, Duration::from_millis(250));

            return ControlFlow::Break(());
        }

        let devices = scan_devices();
        let receiver = match resolve(&devices, "receiver") {
            Ok(device) => device,
            Err(error) => {
                if let Ok(mut live) = services.state.write() {
                    live.connected = false;
                    live.phase = ReceiverPhase::Searching;
                    live.status = format!("Device configuration error · {error}");
                    services.publish(&live, true);
                }

                return ControlFlow::Continue(());
            }
        };

        if let Some(device) = receiver {
            let Some(pid) = u16::from_str_radix(&device.pid, 16).ok() else {
                return ControlFlow::Break(());
            };
            if Decoder::for_receiver(pid).is_none() {
                if let Ok(mut live) = services.state.write() {
                    live.connected = false;
                    live.phase = ReceiverPhase::Searching;
                    live.status = unsupported_receiver_status(pid);
                    services.publish(&live, true);
                }
                return ControlFlow::Break(());
            }
            match open_verified_hid(&device) {
                Ok(mut file) => {
                    let init_error = send_init_commands(&mut file, || {
                        thread::sleep(Duration::from_millis(50));
                    })
                    .err();

                    if let Some(error) = init_error {
                        services.output.neutral();

                        sensors.model.reset_motion();

                        if let Ok(mut live) = services.state.write() {
                            live.connected = false;
                            live.clear_motion_display();
                            live.phase = ReceiverPhase::Searching;
                            live.status = format!("Receiver INIT write failed · retrying: {error}");
                            services.publish(&live, true);
                        }

                        self.last_scan = Instant::now();

                        return ControlFlow::Break(());
                    }

                    if !wait_or_stop(stop, Duration::from_millis(3500)) {
                        *reader = Some(file);

                        return ControlFlow::Break(());
                    }
                    let devices = scan_devices();

                    if let Some(seat_device) = resolve(&devices, "seat")
                        .map_err(|error| eprintln!("Seat configuration error: {error}"))
                        .unwrap_or(None)
                    {
                        if seat_device.path != device.path && seat_device.pid == "BF12" {
                            match open_verified_hid(&seat_device) {
                                Ok(file) => self.seat = Some(file),
                                Err(error) => eprintln!("Seat device unavailable: {error}"),
                            }
                        } else {
                            eprintln!("Unsupported or duplicate receiver/seat mapping rejected");
                        }
                    }
                    if let Ok(mut live) = services.state.write() {
                        live.connected = false;
                        live.phase = ReceiverPhase::Identifying;
                        live.status = format!("Identifying sensors · {}", device.name);
                        services.publish(&live, true);
                    }
                    if device.serial.is_empty()
                        || sensors.battery_receiver.as_deref() != Some(&device.serial)
                    {
                        sensors.battery_trackers = std::array::from_fn(|_| Default::default());
                    }
                    sensors.attach_receiver(pid, &device.serial, &mut file, Instant::now());
                    self.last_poll = Instant::now();
                    *reader = Some(file);
                    services.record(Instant::now(), replay::InputEvent::Connect);
                }
                Err(error) => {
                    if let Ok(mut live) = services.state.write() {
                        live.phase = ReceiverPhase::Searching;
                        live.status = format!("{} · cannot open hidraw: {error}", device.name);
                        services.publish(&live, true);
                    }
                }
            }
        } else if let Ok(mut live) = services.state.write() {
            live.connected = false;
            live.phase = ReceiverPhase::Searching;
            live.status = "No KATVR receiver found · check USB and device permissions".into();
            services.publish(&live, true);
        }
        ControlFlow::Continue(())
    }

    pub(super) fn wait_for_report(
        &mut self,
        file: &mut File,
        now: Instant,
    ) -> Result<bool, String> {
        let poll_command = if now.duration_since(self.last_poll) >= RECEIVER_POLL_PERIOD {
            send_command(file, &POLL)
                .map(|()| self.last_poll = now)
                .map_err(|error| format!("POLL report write failed: {error}"))
        } else {
            Ok(())
        };

        if self
            .seat
            .as_ref()
            .is_some_and(|_| now.duration_since(self.last_seat) >= SEAT_KEEPALIVE_PERIOD)
        {
            let seat_error = self.seat.as_mut().and_then(|seat_file| {
                write_hid_report_once(seat_file, &[0; HID_REPORT_BYTES]).err()
            });

            if let Some(error) = seat_error {
                eprintln!("Seat keepalive failed; releasing optional seat interface: {error}");
                self.seat = None;
            }

            self.last_seat = now;
        }

        poll_command?;

        let mut pollfd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes the single initialized pollfd in this frame.
        let ready = unsafe { libc::poll(&mut pollfd, 1, 50) };
        let poll_error = (ready < 0).then(std::io::Error::last_os_error);
        receiver_poll_readable(ready, pollfd.revents, poll_error)
            .map_err(|error| format!("receiver poll failed: {error}"))
    }
}
