use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub const RING_FRAMES: usize = 32_768;

pub struct StereoRing {
    slots: Box<[UnsafeCell<[f32; 2]>]>,
    write: AtomicUsize,
    read: AtomicUsize,
    callbacks: AtomicU64,
}

unsafe impl Sync for StereoRing {}
unsafe impl Send for StereoRing {}

impl StereoRing {
    pub fn new() -> Self {
        let slots = (0..RING_FRAMES)
            .map(|_| UnsafeCell::new([0.0f32, 0.0f32]))
            .collect();
        return Self {
            slots,
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            callbacks: AtomicU64::new(0),
        };
    }

    pub fn mark_callback(&self) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
    }

    pub fn callbacks(&self) -> u64 {
        return self.callbacks.load(Ordering::Relaxed);
    }

    fn push_frame(&self, write: &mut usize, read: &mut usize, left: f32, right: f32) -> bool {
        if write.wrapping_sub(*read) >= RING_FRAMES {
            return false;
        }
        let slot = &self.slots[*write & (RING_FRAMES - 1)];
        unsafe { *slot.get() = [left, right] };
        *write = write.wrapping_add(1);
        if write.is_multiple_of(64) {
            *read = self.read.load(Ordering::Acquire);
        }
        return true;
    }

    pub fn push_stereo(&self, interleaved: &[f32]) {
        let mut write = self.write.load(Ordering::Relaxed);
        let mut read = self.read.load(Ordering::Acquire);
        for pair in interleaved.as_chunks::<2>().0 {
            if !self.push_frame(&mut write, &mut read, pair[0], pair[1]) {
                break;
            }
        }
        self.write.store(write, Ordering::Release);
    }

    pub fn push_mono(&self, mono: &[f32]) {
        let mut write = self.write.load(Ordering::Relaxed);
        let mut read = self.read.load(Ordering::Acquire);
        for sample in mono {
            if !self.push_frame(&mut write, &mut read, *sample, *sample) {
                break;
            }
        }
        self.write.store(write, Ordering::Release);
    }

    pub fn push_planar(&self, left: &[f32], right: &[f32]) {
        let frames = left.len().min(right.len());
        let mut write = self.write.load(Ordering::Relaxed);
        let mut read = self.read.load(Ordering::Acquire);
        for index in 0..frames {
            if !self.push_frame(&mut write, &mut read, left[index], right[index]) {
                break;
            }
        }
        self.write.store(write, Ordering::Release);
    }

    pub fn pull(&self, out: &mut Vec<f32>) -> usize {
        out.clear();
        let write = self.write.load(Ordering::Acquire);
        let mut read = self.read.load(Ordering::Relaxed);
        if write.wrapping_sub(read) > RING_FRAMES {
            read = write.wrapping_sub(RING_FRAMES);
        }
        let frames = write.wrapping_sub(read);
        let mask = RING_FRAMES - 1;
        for index in 0..frames {
            let slot = &self.slots[read.wrapping_add(index) & mask];
            let pair = unsafe { *slot.get() };
            out.push(pair[0]);
            out.push(pair[1]);
        }
        self.read.store(write, Ordering::Release);
        return frames;
    }

    pub fn discard(&self) {
        let write = self.write.load(Ordering::Acquire);
        self.read.store(write, Ordering::Release);
    }

    pub fn reset(&self) {
        self.write.store(0, Ordering::Release);
        self.read.store(0, Ordering::Release);
    }
}

impl Default for StereoRing {
    fn default() -> Self {
        return Self::new();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, clippy::cast_precision_loss)]
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    #[test]
    fn pull_returns_frames_in_order_and_clears_the_queue() {
        let ring = StereoRing::new();
        let mut input = Vec::new();
        for frame in 0..10 {
            input.extend([frame as f32, -(frame as f32)]);
        }
        ring.push_stereo(&input);
        let mut out = Vec::new();
        assert_eq!(ring.pull(&mut out), 10);
        assert_eq!(out, input);
        assert_eq!(ring.pull(&mut out), 0);
        assert!(out.is_empty());
    }

    #[test]
    fn mono_frames_are_duplicated_and_planar_keeps_channels_apart() {
        let ring = StereoRing::new();
        ring.push_mono(&[0.25, 0.75]);
        ring.push_planar(&[0.1, 0.2], &[0.8, 0.9]);
        let mut out = Vec::new();
        assert_eq!(ring.pull(&mut out), 4);
        assert_eq!(out, vec![0.25, 0.25, 0.75, 0.75, 0.1, 0.8, 0.2, 0.9]);
    }

    #[test]
    fn a_full_ring_drops_new_frames_instead_of_overwriting_unread_ones() {
        let ring = StereoRing::new();
        let batch = vec![1.0f32; RING_FRAMES * 2];
        ring.push_stereo(&batch);
        ring.push_stereo(&[2.0, 2.0]);
        let mut out = Vec::new();
        assert_eq!(ring.pull(&mut out), RING_FRAMES);
        assert!(out.iter().all(|sample| *sample == 1.0));
        ring.push_stereo(&[3.0, 3.0]);
        assert_eq!(ring.pull(&mut out), 1);
        assert_eq!(out, vec![3.0, 3.0]);
    }

    #[test]
    fn wrap_around_keeps_the_latest_window() {
        let ring = StereoRing::new();
        let mut out = Vec::new();
        for round in 0..5u32 {
            let mut input = Vec::new();
            for frame in 0..10_000u32 {
                input.extend([(round * 10_000 + frame) as f32, 0.0]);
            }
            ring.push_stereo(&input);
            assert_eq!(ring.pull(&mut out), 10_000);
            assert_eq!(out[0], (round * 10_000) as f32);
            assert_eq!(out[out.len() - 2], ((round + 1) * 10_000 - 1) as f32);
        }
    }

    #[test]
    fn discard_drops_pending_frames() {
        let ring = StereoRing::new();
        ring.push_stereo(&[1.0, 1.0, 2.0, 2.0]);
        ring.discard();
        let mut out = Vec::new();
        assert_eq!(ring.pull(&mut out), 0);
        ring.push_stereo(&[5.0, 6.0]);
        assert_eq!(ring.pull(&mut out), 1);
        assert_eq!(out, vec![5.0, 6.0]);
    }

    #[test]
    fn concurrent_producer_and_consumer_never_tear_frames() {
        let ring = Arc::new(StereoRing::new());
        let done = Arc::new(AtomicBool::new(false));
        let producer_ring = Arc::clone(&ring);
        let producer_done = Arc::clone(&done);
        let producer = thread::spawn(move || {
            let mut frame = 0u64;
            while frame < 300_000 {
                let chunk: Vec<f32> = (0..128u64)
                    .flat_map(|offset| {
                        let value = (frame + offset) as f32;
                        [value, -value]
                    })
                    .collect();
                producer_ring.push_stereo(&chunk);
                frame += 128;
            }
            producer_done.store(true, Ordering::Release);
        });
        let mut last = -1.0f32;
        let mut out = Vec::new();
        let mut total = 0u64;
        loop {
            let frames = ring.pull(&mut out);
            for pair in out.as_chunks::<2>().0 {
                assert_eq!(pair[0], -pair[1]);
                assert!(
                    pair[0] > last,
                    "frame order broke: {} after {last}",
                    pair[0]
                );
                last = pair[0];
            }
            total += frames as u64;
            if frames == 0 && done.load(Ordering::Acquire) {
                break;
            }
        }
        producer.join().expect("producer thread");
        assert!(total > 0);
        assert!((0.0..=300_031.0).contains(&last));
    }

    #[test]
    fn callback_counter_is_monotonic() {
        let ring = StereoRing::new();
        assert_eq!(ring.callbacks(), 0);
        ring.mark_callback();
        ring.mark_callback();
        assert_eq!(ring.callbacks(), 2);
    }
}
