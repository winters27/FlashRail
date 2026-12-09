//! OLS clock-drift fit (`Fit`) and sample-accurate packet/silence placement (`PartClock`)
//! shared by `--audio-pump` streams so audio timestamps match the video clock cleanly.

use std::collections::VecDeque;

const NS: f64 = 1_000_000_000.0;
const HARD_NS: f64 = 25.0 * 1_000_000.0;
const SCHEDULE_LAG_NS: i64 = 50 * 1_000_000;
const WINDOW_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Observed {
    pub place_ns: Option<i64>,
    pub new_run: bool,
}

#[derive(Clone, Copy, Debug)]
struct SamplePoint {
    pos: f64,
    stamp_ns: f64,
}

/// Sliding OLS regression mapping device frame counter onto monotonic nanoseconds,
/// preserving slope across stream pauses/restarts while flagging real discontinuities.
pub(crate) struct Fit {
    nominal_slope: f64,
    slope: f64,
    intercept: f64,
    last_devpos: Option<u64>,
    last_stamp_ns: Option<i64>,
    points: VecDeque<SamplePoint>,
    run_active: bool,
}

impl Fit {
    pub(crate) fn new(rate: u32) -> Self {
        let nominal = NS / f64::from(rate.max(1));
        Self {
            nominal_slope: nominal,
            slope: nominal,
            intercept: 0.0,
            last_devpos: None,
            last_stamp_ns: None,
            points: VecDeque::with_capacity(WINDOW_CAPACITY),
            run_active: false,
        }
    }

    pub(crate) fn break_run(&mut self) {
        self.run_active = false;
        self.last_devpos = None;
        self.last_stamp_ns = None;
        self.points.clear();
    }

    #[cfg(test)]
    pub(crate) fn slope(&self) -> f64 {
        self.slope
    }

    pub(crate) fn observe(
        &mut self,
        stamp_ns: i64,
        devpos: u64,
        discontinuity: bool,
        timestamp_error: bool,
    ) -> Observed {
        if timestamp_error {
            return Observed {
                place_ns: None,
                new_run: false,
            };
        }

        let pos_frozen = self.last_devpos.is_some_and(|prev| prev == devpos);
        let stamp_jumped = self.last_stamp_ns.is_some_and(|prev| {
            let expected = self
                .last_devpos
                .map_or(0.0, |p| (devpos.saturating_sub(p) as f64) * self.slope);
            let actual = (stamp_ns - prev) as f64;
            (actual - expected).abs() > HARD_NS
        });

        let new_run = !self.run_active || discontinuity || pos_frozen || stamp_jumped;
        if new_run {
            self.run_active = true;
            self.points.clear();
            self.intercept = stamp_ns as f64 - (devpos as f64) * self.slope;
        }

        let pt = SamplePoint {
            pos: devpos as f64,
            stamp_ns: stamp_ns as f64,
        };
        if self.points.len() == WINDOW_CAPACITY {
            self.points.pop_front();
        }
        self.points.push_back(pt);

        if self.points.len() >= 16 {
            let n = self.points.len() as f64;
            let mean_x = self.points.iter().map(|p| p.pos).sum::<f64>() / n;
            let mean_y = self.points.iter().map(|p| p.stamp_ns).sum::<f64>() / n;
            let mut num = 0.0;
            let mut den = 0.0;
            for p in &self.points {
                let dx = p.pos - mean_x;
                num += dx * (p.stamp_ns - mean_y);
                den += dx * dx;
            }
            if den > 1.0 {
                let candidate = num / den;
                let max_drift = self.nominal_slope * 0.02;
                if (candidate - self.nominal_slope).abs() <= max_drift {
                    self.slope = candidate;
                }
            }
            self.intercept = mean_y - self.slope * mean_x;
        }

        self.last_devpos = Some(devpos);
        self.last_stamp_ns = Some(stamp_ns);

        let est = (devpos as f64) * self.slope + self.intercept;
        Observed {
            place_ns: Some(est.round() as i64),
            new_run,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Placed {
    pub zeros: u64,
    pub skip: u32,
    pub repeat: u32,
}

pub(crate) struct PartClock {
    base_ns: i64,
    rate: f64,
    written: u64,
    started: bool,
    last_packet_ns: Option<i64>,
}

impl PartClock {
    pub(crate) fn new(base_ns: i64, rate: u32) -> Self {
        Self {
            base_ns,
            rate: f64::from(rate.max(1)),
            written: 0,
            started: false,
            last_packet_ns: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn written(&self) -> u64 {
        self.written
    }

    fn frames_at(&self, at_ns: i64) -> f64 {
        (at_ns - self.base_ns) as f64 * self.rate / NS
    }

    pub(crate) fn place(&mut self, seen: Observed, frames: u32, now_ns: i64) -> Placed {
        self.last_packet_ns = Some(now_ns);
        let Some(place_ns) = seen.place_ns else {
            if self.started {
                self.written += u64::from(frames);
            }
            return if self.started {
                Placed::default()
            } else {
                Placed {
                    skip: frames,
                    ..Placed::default()
                }
            };
        };
        let diff = self.frames_at(place_ns) - self.written as f64;
        let hard = HARD_NS * self.rate / NS;
        let mut placed = Placed::default();
        if !self.started || diff.abs() > hard {
            if diff > 0.0 {
                placed.zeros = diff.round() as u64;
            } else {
                placed.skip = ((-diff).round() as u64).min(u64::from(frames)) as u32;
            }
        } else if diff >= 1.0 {
            placed.repeat = 1;
        } else if diff <= -1.0 && frames > 1 {
            placed.skip = 1;
        }
        let kept = u64::from(frames - placed.skip) + u64::from(placed.repeat);
        if kept > 0 {
            self.started = true;
        }
        self.written += placed.zeros + kept;
        placed
    }

    pub(crate) fn schedule(&mut self, now_ns: i64) -> u64 {
        if self
            .last_packet_ns
            .is_some_and(|at| now_ns - at < SCHEDULE_LAG_NS)
        {
            return 0;
        }
        let target = self.frames_at(now_ns - SCHEDULE_LAG_NS).floor();
        if target <= self.written as f64 {
            return 0;
        }
        let owed = target as u64 - self.written;
        self.written += owed;
        self.started = true;
        owed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const MS: i64 = 1_000_000;

    struct Device {
        fit: Fit,
        part: PartClock,
        devpos: u64,
        hard: u32,
        soft: u32,
    }

    impl Device {
        fn new(base_ns: i64) -> Device {
            Device {
                fit: Fit::new(RATE),
                part: PartClock::new(base_ns, RATE),
                devpos: 0,
                hard: 0,
                soft: 0,
            }
        }

        fn packet(&mut self, true_ns: i64, stamp_ns: i64) -> Placed {
            let seen = self.fit.observe(stamp_ns, self.devpos, false, false);
            self.devpos += 480;
            let placed = self.part.place(seen, 480, true_ns + 10 * MS);
            if placed.zeros > 0 || placed.skip > 1 {
                self.hard += 1;
            }
            if placed.repeat > 0 || placed.skip == 1 {
                self.soft += 1;
            }
            placed
        }

        fn at_ns(&self) -> i64 {
            (self.part.written() as f64 * NS / f64::from(RATE)) as i64
        }
    }

    #[test]
    fn steady_packets_fill_the_pipe_at_their_own_place() {
        let mut d = Device::new(0);
        let first = d.packet(7 * MS, 7 * MS);
        assert_eq!(first.zeros, 336);
        for i in 1..1000 {
            d.packet(7 * MS + i * 10 * MS, 7 * MS + i * 10 * MS);
        }
        assert_eq!(d.part.written(), 336 + 1000 * 480);
        assert_eq!(d.hard, 1);
        assert_eq!(d.soft, 0);
    }

    #[test]
    fn a_packet_from_before_the_base_is_trimmed_to_start_at_it() {
        let mut d = Device::new(5 * MS);
        let placed = d.packet(0, 0);
        assert_eq!(
            placed,
            Placed {
                zeros: 0,
                skip: 240,
                repeat: 0
            }
        );
        assert_eq!(d.part.written(), 240);
        let mut d = Device::new(50 * MS);
        assert_eq!(d.packet(0, 0).skip, 480);
        assert_eq!(d.part.written(), 0);
        let next = d.packet(10 * MS, 10 * MS);
        assert_eq!(next.skip, 480);
    }

    #[test]
    fn jittered_stamps_for_60_s_fire_no_hard_correction() {
        let mut d = Device::new(0);
        let mut seed = 1u64;
        for i in 0..6000i64 {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let jitter = ((seed >> 33) % 4001) as i64 - 2000;
            let t = 10 * MS + i * 10 * MS;
            d.packet(t, t + jitter * 1000);
        }
        assert_eq!(d.hard, 1);
        let expected = 10 * MS + 6000 * 10 * MS;
        assert!((d.at_ns() - expected).abs() < MS);
    }

    #[test]
    fn a_50_ms_jump_fires_exactly_one_hard_correction() {
        let mut d = Device::new(0);
        for i in 0..300i64 {
            d.packet(i * 10 * MS, i * 10 * MS);
        }
        let before = d.hard;
        for i in 300..600i64 {
            d.packet(i * 10 * MS + 50 * MS, i * 10 * MS + 50 * MS);
        }
        assert_eq!(d.hard - before, 1);
        assert!((d.at_ns() - (600 * 10 * MS + 50 * MS)).abs() < MS);
    }

    #[test]
    fn a_100_ppm_fast_device_stays_on_its_place() {
        let mut d = Device::new(0);
        let step = 10.0 * MS as f64 * (1.0 - 100e-6);
        for i in 0..500 {
            let t = (f64::from(i) * step) as i64;
            d.packet(t, t);
        }
        let next_place = 500.0 * step;
        assert!((d.at_ns() as f64 - next_place).abs() < MS as f64);
        assert!((d.fit.slope() * f64::from(RATE) / NS - (1.0 - 100e-6)).abs() < 20e-6);
        assert_eq!(d.hard, 0);
    }

    #[test]
    fn thirty_seconds_with_no_packets_are_zeros_on_the_schedule() {
        let mut part = PartClock::new(0, RATE);
        let mut owed = 0;
        let mut now = 0;
        while now <= 30_000 * MS {
            owed += part.schedule(now);
            now += 20 * MS;
        }
        let last = now - 20 * MS;
        assert_eq!(owed, ((last - 50 * MS) as f64 * 48_000.0 / NS) as u64);
        assert_eq!(part.written(), owed);
    }

    #[test]
    fn a_silent_loopback_with_a_frozen_position_keeps_its_slope_and_place() {
        let mut d = Device::new(0);
        let step = 10.0 * MS as f64 * (1.0 + 50e-6);
        for i in 0..400 {
            let t = (f64::from(i) * step) as i64;
            d.packet(t, t);
        }
        let slope_before = d.fit.slope();
        let quiet_from = (400.0 * step) as i64;
        let mut now = quiet_from;
        while now < quiet_from + 10_000 * MS {
            now += 20 * MS;
            d.part.schedule(now);
        }
        let seen = d.fit.observe(now, d.devpos, false, false);
        assert!(seen.new_run);
        let placed = d.part.place(seen, 480, now);
        d.devpos += 480;
        assert!(placed.zeros > 0);
        let lands = (d.part.written() - 480) as f64 * NS / f64::from(RATE);
        assert!((lands - now as f64).abs() < MS as f64);
        assert!((d.fit.slope() - slope_before).abs() / slope_before < 20e-6);
    }

    #[test]
    fn a_discontinuity_flag_starts_a_new_run() {
        let mut fit = Fit::new(RATE);
        assert!(fit.observe(0, 0, false, false).new_run);
        assert!(!fit.observe(10 * MS, 480, false, false).new_run);
        assert!(fit.observe(20 * MS, 960, true, false).new_run);
        assert!(fit.observe(30 * MS, 1440, false, true).place_ns.is_none());
    }

    #[test]
    fn a_device_lost_from_10_to_15_s_keeps_the_track_on_the_clock() {
        let mut d = Device::new(0);
        for i in 0..1000i64 {
            d.packet(i * 10 * MS, i * 10 * MS);
        }
        let mut now = 10_000 * MS;
        while now < 15_000 * MS {
            now += 20 * MS;
            d.part.schedule(now);
        }
        d.fit.break_run();
        d.devpos = 0;
        for i in 0..500i64 {
            d.packet(15_000 * MS + i * 10 * MS, 15_000 * MS + i * 10 * MS);
        }
        assert!((d.at_ns() - 20_000 * MS).abs() < MS);
    }

    #[test]
    fn a_ten_second_late_connect_keeps_the_exact_sample_count() {
        let base = 3 * MS;
        let mut d = Device::new(base);
        let mut q = crate::record::pump_queue::Queue::new(768_000);
        for i in 0..1000i64 {
            let t = i * 10 * MS;
            let placed = d.packet(t, t);
            q.push_zeros(placed.zeros * 8);
            q.push_real(vec![1u8; (480 - placed.skip as usize) * 8]);
        }
        let now = 1000 * 10 * MS;
        let queued_frames = q.queued() / 8;
        let want = (now - base) as f64 * 48_000.0 / NS;
        assert!((queued_frames as f64 - want).abs() <= 48.0);
        let mut skipped = 0u64;
        while let Some(crate::record::pump_queue::Head::Zeros(n)) = q.head(1 << 20) {
            skipped += n as u64;
            q.consume(n as u64);
        }
        let first_real_ns = base as f64 + (skipped / 8) as f64 * NS / 48_000.0;
        let packet = (first_real_ns / (10.0 * MS as f64)).round() * 10.0 * MS as f64;
        assert!((first_real_ns - packet).abs() < MS as f64);
        assert!((packet - (now as f64 - 2.0 * NS)).abs() <= 20.0 * MS as f64);
    }
}
