use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReceiverPhase {
    #[default]
    Searching,
    Identifying,
    Streaming,
    Waiting,
    InvalidOrientation,
    Reconnecting,
    Stopped,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveState {
    pub connected: bool,
    pub status: String,
    #[serde(skip)]
    pub phase: ReceiverPhase,
    pub speed: f64,
    pub heading: f64,
    pub direction: f64,
    pub cadence_spm: u32,
    /// Diagnostic-only raw shoe activation candidates, [left, right], since
    /// reader start. Not the Gateway SDK ground flags or physical step counts.
    #[serde(flatten)]
    pub fitness: fitness_observer::FitnessTelemetry,
    pub sensor_rate_hz: [u16; 3],
    /// Rate of fused locomotion updates.
    pub motion_rate_hz: u16,
    /// Rate of successful movement writes, including software refreshes.
    pub output_rate_hz: u16,
    pub moving: bool,
    pub sprinting: bool,
    #[serde(rename = "footL")]
    pub foot_l: [i16; 2],
    #[serde(rename = "footR")]
    pub foot_r: [i16; 2],
    #[serde(rename = "groundedL")]
    pub grounded_l: bool,
    #[serde(rename = "groundedR")]
    pub grounded_r: bool,
    // Direction sensor battery, under the existing serialized field name.
    pub battery: Option<u8>,
    pub fw: Option<u8>,
    pub left_battery: Option<u8>,
    pub right_battery: Option<u8>,
    pub battery_estimates: [crate::battery::Estimate; 3],
    pub left_ready: bool,
    pub right_ready: bool,
    pub hr: Option<u8>,
    pub hmd_yaw: Option<f32>,
    pub stick: [f32; 2],
    pub recenter_seq: u32,
    pub cal_offset: f64,
    pub cal_hmd_offset: Option<f64>,
    pub haptics_supported: bool,
    pub haptics_level: u8,
    pub haptics_error: Option<String>,
    pub game_appid: Option<String>,
    pub game_name: Option<String>,
    pub params: Params,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            connected: false,
            status: "Looking for KAT Walk receiver".into(),
            phase: ReceiverPhase::Searching,
            speed: 0.0,
            heading: 0.0,
            direction: 0.0,
            cadence_spm: 0,
            fitness: Default::default(),
            sensor_rate_hz: [0; 3],
            motion_rate_hz: 0,
            output_rate_hz: 0,
            moving: false,
            sprinting: false,
            foot_l: [0, 0],
            foot_r: [0, 0],
            grounded_l: false,
            grounded_r: false,
            battery: None,
            fw: None,
            left_battery: None,
            right_battery: None,
            battery_estimates: [crate::battery::Estimate::default(); 3],
            left_ready: false,
            right_ready: false,
            hr: None,
            hmd_yaw: None,
            stick: [0.0, 0.0],
            recenter_seq: 0,
            cal_offset: 0.0,
            cal_hmd_offset: None,
            haptics_supported: false,
            haptics_level: 0,
            haptics_error: None,
            game_appid: None,
            game_name: None,
            params: Params::default(),
        }
    }
}

impl LiveState {
    pub(super) fn clear_motion_display(&mut self) {
        self.speed = 0.0;
        self.moving = false;
        self.sprinting = false;
        self.stick = [0.0, 0.0];
    }

    pub(super) fn clear_sensor_display(
        &mut self,
        phase: ReceiverPhase,
        status: &str,
        fitness: fitness_observer::FitnessTelemetry,
    ) {
        self.connected = false;
        self.phase = phase;
        self.status = status.into();
        self.left_ready = false;
        self.right_ready = false;
        self.foot_l = [0, 0];
        self.foot_r = [0, 0];
        self.grounded_l = false;
        self.grounded_r = false;
        self.fitness = fitness;
        self.sensor_rate_hz = [0; 3];
        self.motion_rate_hz = 0;
        self.output_rate_hz = 0;
        self.clear_motion_display();
    }

    pub fn body_relative(&self) -> Option<f64> {
        self.connected
            .then(|| signed_angle(self.heading - self.cal_offset))
    }

    pub fn headset_relative(&self) -> Option<f64> {
        if !self.connected {
            return None;
        }

        let yaw = self.hmd_yaw? as f64;
        let offset = if self.recenter_seq == 0 {
            0.0
        } else {
            self.cal_hmd_offset?
        };

        Some(signed_angle(yaw - offset))
    }
}
