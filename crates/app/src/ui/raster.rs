//! A serial CPU lane shared by Workshop and library thumbnails. Network waits stay outside this queue.
use std::collections::VecDeque;
use std::sync::{Mutex, Weak};

use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;

pub(super) struct Pixels(pub CFRetained<CGImage>, pub usize);
// ImageIO has created an immutable, immediately decoded first frame. AppKit wrappers are made only on the main queue.
unsafe impl Send for Pixels {}

type Job = (Weak<()>, Box<dyn FnOnce() + Send>);

struct Lane {
    queued: VecDeque<Job>,
    running: bool,
}
static LANE: Mutex<Lane> = Mutex::new(Lane { queued: VecDeque::new(), running: false });
const MAX_JOBS: usize = 12;

pub fn submit(owner: &Weak<()>, work: impl FnOnce() + Send + 'static) -> bool {
    let mut lane = LANE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    lane.queued.retain(|(owner, _)| owner.strong_count() > 0);
    if lane.queued.len() >= MAX_JOBS || owner.strong_count() == 0 {
        return false;
    }
    lane.queued.push_back((owner.clone(), Box::new(work)));
    if !lane.running {
        lane.running = true;
        DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(DispatchQoS::UserInitiated))
            .exec_async(run);
    }
    true
}

fn run() {
    loop {
        let task = {
            let mut lane = LANE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(job) = lane.queued.pop_front() else {
                lane.running = false;
                return;
            };
            job
        };
        if task.0.strong_count() != 0 {
            (task.1)();
        }
    }
}
