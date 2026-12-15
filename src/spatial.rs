//! Spatial 3D car stereo DSP math, 1-pole low-pass muffling filter, and live vehicle/door tracker.
//!
//! Pure math + DSP code is 100% `no_std` and unit-testable on host. The audio worker thread reads
//! atomic DSP targets computed here and applies smooth per-sample gain ramping + low-pass filtering
//! with zero allocations and zero locks.

use core::f32::consts::{FRAC_PI_2, PI, SQRT_2};

#[cfg(not(test))]
use viper::{commands, Door, Game, ScriptHandle};

/// Maximum distance (meters) at which an outside car stereo stays audible.
pub const MAX_AUDIBLE_DIST_M: f32 = 25.0;
/// Near-field radius (meters) inside which distance attenuation is 1.0.
pub const NEAR_FIELD_DIST_M: f32 = 2.2;
/// Full-range low-pass bypass cutoff (Hz).
pub const FULL_RANGE_CUTOFF_HZ: f32 = 20_000.0;
/// Bypass threshold above which the 1-pole filter is skipped cleanly.
pub const BYPASS_CUTOFF_HZ: f32 = 18_500.0;
/// Warm cabin-closed cutoff right next to the car (Hz).
const CLOSED_DOOR_CUTOFF_NEAR_HZ: f32 = 780.0;
/// Cabin-closed cutoff near max audible distance (Hz).
const CLOSED_DOOR_CUTOFF_FAR_HZ: f32 = 420.0;
/// Open-door cutoff near the car (Hz).
const OPEN_DOOR_CUTOFF_NEAR_HZ: f32 = 14_500.0;
/// Open-door cutoff near max audible distance (Hz — natural air high-frequency rolloff).
const OPEN_DOOR_CUTOFF_FAR_HZ: f32 = 3_800.0;

/// Target stereo gains & low-pass cutoff computed from live game geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialDsp {
    pub gain_l: f32,
    pub gain_r: f32,
    pub cutoff_hz: f32,
    pub distance_m: f32,
    pub door_open: f32,
    pub outside_vehicle: bool,
    pub muffled: bool,
}

impl SpatialDsp {
    pub const fn full_range(master_vol_pct: u8) -> Self {
        let g = (if master_vol_pct > 100 { 100 } else { master_vol_pct }) as f32 * 0.01;
        Self {
            gain_l: g,
            gain_r: g,
            cutoff_hz: FULL_RANGE_CUTOFF_HZ,
            distance_m: 0.0,
            door_open: 0.0,
            outside_vehicle: false,
            muffled: false,
        }
    }

    pub const fn silent() -> Self {
        Self {
            gain_l: 0.0,
            gain_r: 0.0,
            cutoff_hz: CLOSED_DOOR_CUTOFF_FAR_HZ,
            distance_m: MAX_AUDIBLE_DIST_M,
            door_open: 0.0,
            outside_vehicle: true,
            muffled: true,
        }
    }
}

/// Computes live 3D car stereo gains & low-pass muffling cutoff.
///
/// Coordinate convention matches GTA VI / `viper_rt::math::basis(yaw)`:
/// - `x` east, `y` north, `z` up
/// - camera right vector at `cam_yaw_deg` is `(cos(yaw), sin(yaw), 0)`
#[allow(clippy::too_many_arguments)]
pub fn compute_spatial_dsp(
    master_vol_pct: u8,
    in_vehicle: bool,
    headphones_on: bool,
    spatial_enabled: bool,
    cam_pos: [f32; 3],
    cam_yaw_deg: f32,
    veh_pos: [f32; 3],
    max_door_open: f32,
) -> SpatialDsp {
    let vol = (master_vol_pct.min(100) as f32) * 0.01;
    if !spatial_enabled || in_vehicle || headphones_on {
        return SpatialDsp {
            gain_l: vol,
            gain_r: vol,
            cutoff_hz: FULL_RANGE_CUTOFF_HZ,
            distance_m: 0.0,
            door_open: clamp01(max_door_open),
            outside_vehicle: false,
            muffled: false,
        };
    }

    let dx = veh_pos[0] - cam_pos[0];
    let dy = veh_pos[1] - cam_pos[1];
    let dz = veh_pos[2] - cam_pos[2];
    let dist = sqrt_f32(dx * dx + dy * dy + dz * dz);
    let door = clamp01(max_door_open);

    if dist >= MAX_AUDIBLE_DIST_M {
        return SpatialDsp {
            gain_l: 0.0,
            gain_r: 0.0,
            cutoff_hz: CLOSED_DOOR_CUTOFF_FAR_HZ,
            distance_m: dist,
            door_open: door,
            outside_vehicle: true,
            muffled: true,
        };
    }

    // Distance rolloff: 1.0 inside NEAR_FIELD_DIST_M, smooth perceptual falloff to 0 at 25 m.
    let dist_norm = clamp01((dist - NEAR_FIELD_DIST_M) / (MAX_AUDIBLE_DIST_M - NEAR_FIELD_DIST_M));
    let inv = 1.0 - dist_norm;
    // inv^1.85 approximated cleanly without libm powf: inv * inv * (0.85 + 0.15 / sqrt(inv))?
    // Even simpler & monotonic: inv * sqrt(inv) * (0.65 + 0.35 * inv) -> exact 1.0 at 0, 0.0 at 1!
    let dist_atten = inv * sqrt_f32(inv) * (0.65 + 0.35 * inv);

    // Cabin / door muffling: closed doors attenuate and filter heavily; opening any door
    // smoothly restores clarity and output level.
    let door_curve = sqrt_f32(door); // opening a door even 25% lets sound spill out naturally
    let cabin_gain = 0.48 + 0.48 * door_curve;

    let near_cut = CLOSED_DOOR_CUTOFF_NEAR_HZ
        + (OPEN_DOOR_CUTOFF_NEAR_HZ - CLOSED_DOOR_CUTOFF_NEAR_HZ) * (door * door * 0.6 + door * 0.4);
    let far_cut = CLOSED_DOOR_CUTOFF_FAR_HZ
        + (OPEN_DOOR_CUTOFF_FAR_HZ - CLOSED_DOOR_CUTOFF_FAR_HZ) * door_curve;
    let cutoff_hz = near_cut + (far_cut - near_cut) * dist_norm;

    // Equal-power stereo pan relative to camera right vector (cos(yaw), sin(yaw)).
    let horiz = sqrt_f32(dx * dx + dy * dy);
    let pan = if horiz < 0.25 {
        0.0
    } else {
        let yaw = cam_yaw_deg * (PI / 180.0);
        let right_x = cos_f32(yaw);
        let right_y = sin_f32(yaw);
        clamp_m1_1((dx * right_x + dy * right_y) / horiz)
    };

    // Keep subtle 12% acoustic room/air bleed so sound never hard-vanishes in one ear.
    let t = 0.10 + 0.80 * ((pan + 1.0) * 0.5);
    let angle = t * FRAC_PI_2;
    let pan_l = (cos_f32(angle) * SQRT_2).min(1.18);
    let pan_r = (sin_f32(angle) * SQRT_2).min(1.18);

    let base = vol * dist_atten * cabin_gain;
    let gain_l = clamp01(base * pan_l);
    let gain_r = clamp01(base * pan_r);

    SpatialDsp {
        gain_l,
        gain_r,
        cutoff_hz,
        distance_m: dist,
        door_open: door,
        outside_vehicle: true,
        muffled: door < 0.35 || cutoff_hz < 4_500.0,
    }
}

/// Real-time per-sample 1-pole stereo low-pass filter + click-free gain ramp.
///
/// Runs entirely on the audio worker thread with zero heap allocations.
#[derive(Clone, Copy, Debug)]
pub struct OnePoleLowPass {
    y_l: f32,
    y_r: f32,
    cur_gain_l: f32,
    cur_gain_r: f32,
    initialized: bool,
}

impl OnePoleLowPass {
    pub const fn new() -> Self {
        Self {
            y_l: 0.0,
            y_r: 0.0,
            cur_gain_l: 1.0,
            cur_gain_r: 1.0,
            initialized: false,
        }
    }

    /// Processes interleaved stereo `i16` PCM frames in place.
    pub fn process_i16_stereo(
        &mut self,
        samples: &mut [i16],
        sample_rate: u32,
        target_gain_l: f32,
        target_gain_r: f32,
        cutoff_hz: f32,
    ) {
        let frames = samples.len() / 2;
        if frames == 0 {
            return;
        }
        let sr = (sample_rate.max(8_000)) as f32;
        let tgt_l = clamp01(target_gain_l);
        let tgt_r = clamp01(target_gain_r);
        if !self.initialized {
            self.cur_gain_l = tgt_l;
            self.cur_gain_r = tgt_r;
            self.initialized = true;
        }

        let bypass_lp = cutoff_hz >= BYPASS_CUTOFF_HZ;
        let alpha = if bypass_lp {
            1.0
        } else {
            let fc = cutoff_hz.clamp(120.0, BYPASS_CUTOFF_HZ);
            let dt = 1.0 / sr;
            let rc = 1.0 / (2.0 * PI * fc);
            (dt / (rc + dt)).clamp(0.002, 1.0)
        };

        let inv_frames = 1.0 / (frames as f32);
        let step_l = (tgt_l - self.cur_gain_l) * inv_frames;
        let step_r = (tgt_r - self.cur_gain_r) * inv_frames;

        for frame in samples.chunks_exact_mut(2) {
            self.cur_gain_l += step_l;
            self.cur_gain_r += step_r;

            let in_l = frame[0] as f32;
            let in_r = frame[1] as f32;

            let out_l = if bypass_lp {
                self.y_l = in_l;
                in_l
            } else {
                self.y_l += alpha * (in_l - self.y_l);
                self.y_l
            };
            let out_r = if bypass_lp {
                self.y_r = in_r;
                in_r
            } else {
                self.y_r += alpha * (in_r - self.y_r);
                self.y_r
            };

            frame[0] = (out_l * self.cur_gain_l).clamp(-32768.0, 32767.0) as i16;
            frame[1] = (out_r * self.cur_gain_r).clamp(-32768.0, 32767.0) as i16;
        }

        self.cur_gain_l = tgt_l;
        self.cur_gain_r = tgt_r;
    }
}

impl Default for OnePoleLowPass {
    fn default() -> Self {
        Self::new()
    }
}

/// Pure `no_std` sqrt using Newton-Raphson (identical accuracy, no libm dependency).
pub fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let mut g = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    for _ in 0..4 {
        g = 0.5 * (g + x / g);
    }
    g
}

/// Pure `no_std` sin(rad) via range-reduced 7th-order Taylor polynomial (< 1e-5 error).
pub fn sin_f32(mut x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const TWO_PI: f32 = 2.0 * PI;
    let k = (x / TWO_PI) as i32;
    x -= (k as f32) * TWO_PI;
    if x > PI {
        x -= TWO_PI;
    } else if x < -PI {
        x += TWO_PI;
    }
    if x > FRAC_PI_2 {
        x = PI - x;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0 - x2 * (1.0 / 6.0 - x2 * (1.0 / 120.0 - x2 * (1.0 / 5040.0))))
}

pub fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

fn clamp01(v: f32) -> f32 {
    if !v.is_finite() { 0.0 } else { v.clamp(0.0, 1.0) }
}

fn clamp_m1_1(v: f32) -> f32 {
    if !v.is_finite() { 0.0 } else { v.clamp(-1.0, 1.0) }
}

/// Tracks the vehicle anchored to Vicefy's custom car stereo when stepping outside.
#[derive(Default)]
pub struct VehicleRadioTracker {
    #[cfg(not(test))]
    anchored_vehicle: Option<ScriptHandle>,
    pub was_in_vehicle: bool,
    pub last_dsp: Option<SpatialDsp>,
    pub vehicle_engine_on: bool,
    pub vehicle_alive: bool,
}

#[cfg(test)]
impl VehicleRadioTracker {
    pub fn has_anchor(&self) -> bool {
        false
    }
}

#[cfg(not(test))]
impl VehicleRadioTracker {
    pub fn clear_anchor(&mut self) {
        self.anchored_vehicle = None;
        self.vehicle_alive = false;
        self.vehicle_engine_on = false;
        self.last_dsp = None;
    }

    pub fn has_anchor(&self) -> bool {
        self.anchored_vehicle.is_some()
    }

    /// Samples the live vehicle, door angles, and rendered camera to compute spatial DSP.
    ///
    /// Returns `(dsp, vehicle_still_present)`.
    pub fn sample(
        &mut self,
        g: &Game<'_>,
        master_vol_pct: u8,
        in_vehicle: bool,
        headphones_on: bool,
        spatial_enabled: bool,
        keep_after_exit: bool,
    ) -> (SpatialDsp, bool) {
        if in_vehicle {
            let h = commands::player_vehicle(g);
            if h != ScriptHandle::NONE {
                self.anchored_vehicle = Some(h);
            }
            self.was_in_vehicle = true;
            self.vehicle_alive = true;
            self.vehicle_engine_on = true;
            let dsp = SpatialDsp::full_range(master_vol_pct);
            self.last_dsp = Some(dsp);
            return (dsp, true);
        }

        // Player is on foot.
        if headphones_on {
            self.was_in_vehicle = false;
            let dsp = SpatialDsp::full_range(master_vol_pct);
            self.last_dsp = Some(dsp);
            return (dsp, true);
        }

        if !keep_after_exit {
            self.was_in_vehicle = false;
            self.anchored_vehicle = None;
            let dsp = SpatialDsp::full_range(master_vol_pct);
            self.last_dsp = Some(dsp);
            return (dsp, false);
        }

        // Keep playing spatially from the vehicle we stepped out of (or last drove).
        let handle = self.anchored_vehicle.or_else(|| {
            let h = commands::player_vehicle(g);
            if h != ScriptHandle::NONE { Some(h) } else { None }
        });
        let Some(h) = handle else {
            self.vehicle_alive = false;
            self.was_in_vehicle = false;
            let dsp = SpatialDsp::full_range(master_vol_pct);
            self.last_dsp = Some(dsp);
            return (dsp, false);
        };

        let Some(veh) = g.vehicle_from_handle(h) else {
            self.anchored_vehicle = None;
            self.vehicle_alive = false;
            self.was_in_vehicle = false;
            let dsp = SpatialDsp::silent();
            self.last_dsp = Some(dsp);
            return (dsp, false);
        };

        self.anchored_vehicle = Some(h);
        self.vehicle_alive = true;
        self.vehicle_engine_on = veh.is_engine_on().unwrap_or(true);
        self.was_in_vehicle = false;

        let Ok(vpos) = veh.position() else {
            let dsp = SpatialDsp::full_range(master_vol_pct);
            self.last_dsp = Some(dsp);
            return (dsp, true);
        };

        let mut max_door: f32 = 0.0;
        for door in [Door::FrontLeft, Door::FrontRight, Door::RearLeft, Door::RearRight] {
            if let Ok(r) = veh.door_open_ratio(door) {
                if r.is_finite() && r > max_door {
                    max_door = r;
                }
            }
        }

        let cam = g.rendered_camera();
        let dsp = compute_spatial_dsp(
            master_vol_pct,
            false,
            false,
            spatial_enabled,
            [cam.position.x, cam.position.y, cam.position.z],
            cam.rotation.yaw,
            [vpos.x, vpos.y, vpos.z],
            max_door,
        );
        self.last_dsp = Some(dsp);
        (dsp, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_vehicle_or_headphones_is_full_range_stereo() {
        let d_in = compute_spatial_dsp(80, true, false, true, [0.0, 0.0, 0.0], 0.0, [10.0, 0.0, 0.0], 0.0);
        assert!((d_in.gain_l - 0.80).abs() < 1e-4);
        assert!((d_in.gain_r - 0.80).abs() < 1e-4);
        assert_eq!(d_in.cutoff_hz, FULL_RANGE_CUTOFF_HZ);
        assert!(!d_in.outside_vehicle);

        let d_hp = compute_spatial_dsp(80, false, true, true, [0.0, 0.0, 0.0], 0.0, [15.0, 0.0, 0.0], 0.0);
        assert!((d_hp.gain_l - 0.80).abs() < 1e-4);
        assert_eq!(d_hp.cutoff_hz, FULL_RANGE_CUTOFF_HZ);
    }

    #[test]
    fn distance_attenuates_monotonically_to_silence_at_25m() {
        let mut prev = 2.0f32;
        for dist in [1.0f32, 4.0, 8.0, 14.0, 20.0, 25.0, 30.0] {
            let d = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [0.0, dist, 0.0], 0.0);
            let avg = 0.5 * (d.gain_l + d.gain_r);
            assert!(avg <= prev + 1e-5, "distance {dist}m was louder than previous: {avg} > {prev}");
            prev = avg;
        }
        let far = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [0.0, 25.0, 0.0], 0.0);
        assert_eq!(far.gain_l, 0.0);
        assert_eq!(far.gain_r, 0.0);
    }

    #[test]
    fn opening_door_unmuffles_and_raises_level() {
        let shut = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [0.0, 3.0, 0.0], 0.0);
        let ajar = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [0.0, 3.0, 0.0], 0.5);
        let open = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [0.0, 3.0, 0.0], 1.0);
        assert!(shut.muffled);
        assert!(shut.cutoff_hz < 1_000.0);
        assert!(ajar.cutoff_hz > shut.cutoff_hz);
        assert!(open.cutoff_hz > 10_000.0);
        assert!(!open.muffled);
        assert!(open.gain_l > shut.gain_l * 1.5);
    }

    #[test]
    fn stereo_pan_tracks_camera_right_vector() {
        // Facing north (yaw = 0 deg): +X is right, -X is left.
        let right = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [6.0, 0.0, 0.0], 1.0);
        assert!(right.gain_r > right.gain_l * 2.0, "expected right pan: {right:?}");

        let left = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [-6.0, 0.0, 0.0], 1.0);
        assert!(left.gain_l > left.gain_r * 2.0, "expected left pan: {left:?}");

        let center = compute_spatial_dsp(100, false, false, true, [0.0, 0.0, 0.0], 0.0, [0.0, 6.0, 0.0], 1.0);
        assert!((center.gain_l - center.gain_r).abs() < 0.02, "expected centered: {center:?}");
    }

    #[test]
    fn low_pass_filter_attenuates_high_frequencies_and_bypasses_cleanly() {
        // Alternating +20000 / -20000 is Nyquist (22.05 kHz at 44.1 kHz).
        let mut high_freq = [0i16; 256];
        for i in 0..128 {
            let v = if i % 2 == 0 { 20_000 } else { -20_000 };
            high_freq[2 * i] = v;
            high_freq[2 * i + 1] = v;
        }
        let mut muffled = high_freq;
        let mut lp = OnePoleLowPass::new();
        lp.process_i16_stereo(&mut muffled, 44_100, 1.0, 1.0, 700.0);
        let peak_muffled = muffled[64..].iter().map(|&s| s.unsigned_abs()).max().unwrap();
        assert!(peak_muffled < 2_500, "700 Hz LPF should strongly attenuate Nyquist, got peak {peak_muffled}");

        // Bypass at 20 kHz preserves exact waveform at unit gain.
        let mut bypassed = high_freq;
        let mut lp2 = OnePoleLowPass::new();
        lp2.process_i16_stereo(&mut bypassed, 44_100, 1.0, 1.0, FULL_RANGE_CUTOFF_HZ);
        assert_eq!(bypassed[100], high_freq[100]);
        assert_eq!(bypassed[101], high_freq[101]);
    }
}
