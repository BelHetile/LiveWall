use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};

const OUTPUT_RING_FRAMES: usize = 8192;

pub(super) struct FrameRing {
    slots: Vec<f32>,
    capacity: usize,
    head: usize,
    len: usize,
}

impl FrameRing {
    pub(super) fn new(frames: usize) -> Self {
        return Self {
            slots: vec![0.0f32; frames * 2],
            capacity: frames,
            head: 0,
            len: 0,
        };
    }

    pub(super) fn frames(&self) -> usize {
        return self.len;
    }

    pub(super) fn free(&self) -> usize {
        return self.capacity - self.len;
    }

    pub(super) fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    pub(super) fn push(&mut self, samples: &[f32]) {
        let frames = samples.len() / 2;
        if frames == 0 {
            return;
        }
        let tail = (self.head + self.len) % self.capacity;
        let first = frames.min(self.capacity - tail);
        let dst = tail * 2;
        let take = first * 2;
        self.slots[dst..dst + take].copy_from_slice(&samples[..take]);
        let rest = frames - first;
        if rest > 0 {
            self.slots[..rest * 2].copy_from_slice(&samples[take..take + rest * 2]);
        }
        self.len += frames;
    }

    pub(super) fn consume(&mut self, frames: usize) {
        let count = frames.min(self.len);
        self.head = (self.head + count) % self.capacity;
        self.len -= count;
    }

    pub(super) fn mix_into(
        &mut self,
        out: &mut [f32],
        out_offset_frames: usize,
        frames: usize,
        gain: f32,
    ) -> usize {
        let count = frames.min(self.len);
        if count == 0 {
            return 0;
        }
        let first = count.min(self.capacity - self.head);
        let dest = &mut out[out_offset_frames * 2..(out_offset_frames + count) * 2];
        let src = &self.slots[self.head * 2..(self.head + first) * 2];
        for (dst, sample) in dest[..first * 2].iter_mut().zip(src) {
            *dst += *sample * gain;
        }
        let rest = count - first;
        if rest > 0 {
            let src = &self.slots[..rest * 2];
            for (dst, sample) in dest[first * 2..].iter_mut().zip(src) {
                *dst += *sample * gain;
            }
        }
        self.head = (self.head + count) % self.capacity;
        self.len -= count;
        return count;
    }
}

pub(super) struct OutputRing {
    slots: Box<[UnsafeCell<[f32; 2]>]>,
    write: AtomicUsize,
    read: AtomicUsize,
}

unsafe impl Sync for OutputRing {}
unsafe impl Send for OutputRing {}

impl OutputRing {
    pub(super) fn new() -> Self {
        let slots = (0..OUTPUT_RING_FRAMES)
            .map(|_| UnsafeCell::new([0.0f32, 0.0f32]))
            .collect();
        return Self {
            slots,
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        };
    }

    pub(super) fn frames(&self) -> usize {
        let write = self.write.load(Ordering::Acquire);
        let read = self.read.load(Ordering::Acquire);
        return write.wrapping_sub(read).min(OUTPUT_RING_FRAMES);
    }

    pub(super) fn free_frames(&self) -> usize {
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        return OUTPUT_RING_FRAMES - write.wrapping_sub(read).min(OUTPUT_RING_FRAMES);
    }

    pub(super) fn push(&self, interleaved: &[f32]) {
        let mut write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        let free = OUTPUT_RING_FRAMES - write.wrapping_sub(read).min(OUTPUT_RING_FRAMES);
        let frames = (interleaved.len() / 2).min(free);
        for index in 0..frames {
            let slot = &self.slots[(write.wrapping_add(index)) & (OUTPUT_RING_FRAMES - 1)];
            unsafe {
                *slot.get() = [interleaved[index * 2], interleaved[index * 2 + 1]];
            }
        }
        write = write.wrapping_add(frames);
        self.write.store(write, Ordering::Release);
    }

    pub(super) fn pull_into(&self, out: &mut [f32], frames: usize, gain: f32) -> usize {
        let write = self.write.load(Ordering::Acquire);
        let mut read = self.read.load(Ordering::Relaxed);
        let available = write.wrapping_sub(read).min(OUTPUT_RING_FRAMES);
        let count = frames.min(available).min(out.len() / 2);
        for index in 0..count {
            let slot = &self.slots[(read.wrapping_add(index)) & (OUTPUT_RING_FRAMES - 1)];
            let pair = unsafe { *slot.get() };
            out[index * 2] = (pair[0] * gain).clamp(-1.0, 1.0);
            out[index * 2 + 1] = (pair[1] * gain).clamp(-1.0, 1.0);
        }
        read = read.wrapping_add(count);
        self.read.store(read, Ordering::Release);
        return count;
    }

    pub(super) fn reset(&self) {
        self.write.store(0, Ordering::Release);
        self.read.store(0, Ordering::Release);
    }
}
