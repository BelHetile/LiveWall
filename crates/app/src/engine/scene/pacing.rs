pub fn effective_rate(display_hz: u32, fps_limit: u32) -> f64 {
    let display = f64::from(display_hz.max(1));
    let limit = f64::from(fps_limit.max(1));
    return display.min(limit);
}

#[derive(Debug, Clone)]
pub struct Pacer {
    rate: f64,
    interval: f64,
    anchor: f64,
    next: Option<f64>,
}

impl Pacer {
    pub fn new(rate_hz: f64) -> Self {
        let rate = rate_hz.max(1.0);
        return Self {
            rate,
            interval: 1.0 / rate,
            anchor: 0.0,
            next: None,
        };
    }

    pub fn set_rate(&mut self, rate_hz: f64, now: f64) {
        let rate = rate_hz.max(1.0);
        if (rate - self.rate).abs() < 1e-9 {
            return;
        }
        self.rate = rate;
        self.interval = 1.0 / rate;
        self.anchor = now;
        if self.next.is_some() {
            self.next = Some(now);
        }
    }

    pub fn start(&mut self, now: f64) {
        self.anchor = now;
        self.next = Some(now);
    }

    pub fn stop(&mut self) {
        self.next = None;
    }

    pub fn is_running(&self) -> bool {
        return self.next.is_some();
    }

    pub fn due(&mut self, now: f64) -> bool {
        let Some(next) = self.next else {
            return false;
        };
        if now + 1e-9 < next {
            return false;
        }
        let slots = ((now - self.anchor) / self.interval).floor() + 1.0;
        let mut upcoming = self.anchor + slots * self.interval;
        if upcoming <= now + 1e-9 {
            upcoming = now + self.interval;
        }
        self.next = Some(upcoming);
        return true;
    }

    pub fn wait(&self, now: f64) -> Option<f64> {
        return self.next.map(|next| (next - now).max(0.0));
    }
}

#[derive(Debug, Clone, Default)]
pub struct Timeline {
    base: f64,
    since: Option<f64>,
}

impl Timeline {
    pub fn at(base: f64) -> Self {
        return Self {
            base: base.max(0.0),
            since: None,
        };
    }

    pub fn resume(&mut self, now: f64) {
        if self.since.is_none() {
            self.since = Some(now);
        }
    }

    pub fn pause(&mut self, now: f64) {
        if let Some(since) = self.since.take() {
            self.base += (now - since).max(0.0);
        }
    }

    pub fn time(&self, now: f64) -> f64 {
        return self.base + self.since.map_or(0.0, |since| (now - since).max(0.0));
    }

    pub fn playing(&self) -> bool {
        return self.since.is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_is_the_lower_of_display_and_limit() {
        assert!((effective_rate(120, 30) - 30.0).abs() < f64::EPSILON);
        assert!((effective_rate(120, 60) - 60.0).abs() < f64::EPSILON);
        assert!((effective_rate(60, 120) - 60.0).abs() < f64::EPSILON);
        assert!((effective_rate(0, 30) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn pacer_waits_for_each_slot() {
        let mut pacer = Pacer::new(60.0);
        pacer.start(10.0);
        assert!(pacer.due(10.0));
        assert!(!pacer.due(10.005));
        assert!((pacer.wait(10.005).unwrap() - (1.0 / 60.0 - 0.005)).abs() < 1e-9);
        assert!(pacer.due(10.02));
    }

    #[test]
    fn late_frames_skip_the_missed_slots() {
        let mut pacer = Pacer::new(30.0);
        pacer.start(0.0);
        assert!(pacer.due(0.0));
        assert!(pacer.due(0.2));
        let next = pacer.wait(0.2).expect("running");
        assert!((0.2 + next - 7.0 / 30.0).abs() < 1e-9);
        assert!(!pacer.due(0.2 + next - 0.005));
        assert!(pacer.due(0.2 + next));
        assert!(pacer.due(0.5));
        let next = pacer.wait(0.5).expect("running");
        assert!((0.5 + next - 16.0 / 30.0).abs() < 1e-9);
    }

    #[test]
    fn stopped_pacer_never_fires() {
        let mut pacer = Pacer::new(60.0);
        pacer.start(0.0);
        pacer.stop();
        assert!(!pacer.is_running());
        assert!(!pacer.due(100.0));
        assert!(pacer.wait(100.0).is_none());
    }

    #[test]
    fn changing_rate_restarts_the_grid() {
        let mut pacer = Pacer::new(60.0);
        pacer.start(1.0);
        assert!(pacer.due(1.0));
        pacer.set_rate(30.0, 1.01);
        assert!((pacer.rate - 30.0).abs() < 1e-9);
        assert!(pacer.due(1.01));
        let next = pacer.wait(1.01).expect("running");
        assert!((next - (1.0 / 30.0)).abs() < 1e-9);
    }

    #[test]
    fn timeline_does_not_count_paused_time() {
        let mut timeline = Timeline::default();
        timeline.resume(1.0);
        assert!((timeline.time(3.0) - 2.0).abs() < 1e-9);
        timeline.pause(3.0);
        assert!((timeline.time(50.0) - 2.0).abs() < 1e-9);
        timeline.resume(50.0);
        assert!((timeline.time(50.5) - 2.5).abs() < 1e-9);
    }

    #[test]
    fn timeline_starts_from_a_saved_time() {
        let mut timeline = Timeline::at(12.5);
        timeline.resume(5.0);
        assert!((timeline.time(6.0) - 13.5).abs() < 1e-9);
        timeline.pause(6.0);
        timeline.resume(20.0);
        assert!((timeline.time(21.0) - 14.5).abs() < 1e-9);
    }

    #[test]
    fn repeated_pause_and_resume_are_idempotent() {
        let mut timeline = Timeline::default();
        timeline.resume(0.0);
        timeline.resume(5.0);
        timeline.pause(6.0);
        timeline.pause(20.0);
        assert!((timeline.time(30.0) - 6.0).abs() < 1e-9);
    }
}
