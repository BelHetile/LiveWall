use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_avf_audio::AVAudioPlayer;
use objc2_foundation::NSData;
use scene::document::Playlist;
use scene::render::{Renderer, Sound};

const ENDLESS: isize = -1;

#[derive(Default)]
struct Voice {
    player: Option<Retained<AVAudioPlayer>>,
    paused: bool,
    finished: bool,
    turn: usize,
    resting: Option<Instant>,
}

#[derive(Default)]
pub struct Voices {
    list: BTreeMap<usize, Voice>,
}

fn chance() -> f32 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.subsec_nanos());
    let mixed = nanos.wrapping_mul(2_654_435_769) >> 16;
    return f32::from(u16::try_from(mixed).unwrap_or(0)) / f32::from(u16::MAX);
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn pick(playlist: Playlist, turn: usize, count: usize, chance: f32) -> usize {
    if playlist == Playlist::Random {
        return ((chance * count as f32) as usize).min(count - 1);
    }
    return turn % count;
}

impl Voice {
    fn pause(&mut self) {
        if let Some(player) = self.player.as_ref().filter(|_| !self.paused) {
            unsafe { player.pause() };
            self.paused = true;
        }
    }

    fn begin(&mut self, sound: &Sound, level: f32, renderer: &Renderer) {
        if crate::staging_active() {
            return;
        }
        let count = sound.files.len();
        let file = &sound.files[pick(sound.playlist, self.turn, count, chance())];
        self.turn += 1;
        let Some(bytes) = renderer.file(file) else { return };
        let data = NSData::with_bytes(&bytes);
        let Ok(player) = (unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }) else {
            tracing::info!(%file, "a sound of the scene cannot be played");
            self.finished = true;
            return;
        };
        unsafe {
            player.setVolume(level);
            if count == 1 && sound.playlist == Playlist::Loop {
                player.setNumberOfLoops(ENDLESS);
            }
            player.play();
        }
        self.paused = false;
        self.player = Some(player);
    }

    fn update(&mut self, sound: &Sound, volume: f32, renderer: &Renderer) {
        if !sound.playing || sound.files.is_empty() {
            self.pause();
            self.finished = false;
            return;
        }
        let level = (sound.volume * volume).clamp(0.0, 1.0);
        if let Some(player) = &self.player {
            unsafe { player.setVolume(level) };
            if std::mem::take(&mut self.paused) {
                unsafe { player.play() };
                return;
            }
            if unsafe { player.isPlaying() } {
                return;
            }
            self.player = None;
            self.finished = sound.playlist == Playlist::Single;
            let (shortest, longest) = sound.pause;
            let rest = shortest + (longest - shortest).max(0.0) * chance();
            let rest = Duration::try_from_secs_f32(rest).unwrap_or_default();
            self.resting = (sound.playlist == Playlist::Random).then(|| Instant::now() + rest);
        }
        if !self.finished && self.resting.is_none_or(|until| Instant::now() >= until) {
            self.begin(sound, level, renderer);
        }
    }
}

impl Voices {
    pub fn update(&mut self, renderer: &Renderer, volume: f32) {
        if crate::staging_active() {
            return;
        }
        for sound in renderer.sounds() {
            self.list.entry(sound.object).or_default().update(&sound, volume, renderer);
        }
    }

    pub fn pause(&mut self) {
        self.list.values_mut().for_each(Voice::pause);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_choose_their_next_sound() {
        let order: Vec<usize> = (0..5).map(|turn| pick(Playlist::Loop, turn, 3, 0.9)).collect();
        assert_eq!(order, [0, 1, 2, 0, 1]);
        assert_eq!(pick(Playlist::Random, 7, 3, 0.0), 0);
        assert_eq!(pick(Playlist::Random, 7, 3, 1.0), 2);
        assert!((0.0..=1.0).contains(&chance()));
    }
}
