use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_avf_audio::AVAudioPlayer;
use objc2_foundation::NSData;
use scene::document::Playlist;
use scene::render::{Renderer, Sound};

const ENDLESS: isize = -1;
// The Mac may have nothing to play on for a while, as when it wakes up or the speakers change.
const RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Voice {
    player: Option<Retained<AVAudioPlayer>>,
    paused: bool,
    retry_file: Option<usize>,
    finished: bool,
    turn: usize,
    resting: Option<Instant>,
    unavailable: BTreeSet<usize>,
    present: bool,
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

// A failed resume is not the end of a track: keep the positioned player until the audio route returns.
fn resume_paused(paused: &mut bool, resting: &mut Option<Instant>, now: Instant, play: impl FnOnce() -> bool) -> bool {
    if !*paused {
        return false;
    }
    if resting.is_none_or(|until| now >= until) {
        if play() {
            *paused = false;
            *resting = None;
        } else {
            *resting = now.checked_add(RETRY);
        }
    }
    return true;
}

impl Drop for Voice {
    fn drop(&mut self) {
        if let Some(player) = &self.player {
            unsafe { player.stop() };
        }
    }
}

impl Voice {
    fn next_file(&mut self, playlist: Playlist, count: usize, chance: f32) -> Option<usize> {
        if count == 0 || self.unavailable.len() == count {
            return None;
        }
        let start = self
            .retry_file
            .take()
            .filter(|index| *index < count)
            .unwrap_or_else(|| pick(playlist, self.turn, count, chance));
        let file = (start..count).chain(0..start).find(|index| !self.unavailable.contains(index))?;
        self.turn = file + 1;
        return Some(file);
    }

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
        let Some(index) = self.next_file(sound.playlist, count, chance()) else { return };
        let file = &sound.files[index];
        let Some(bytes) = renderer.file(file) else {
            self.unavailable.insert(index);
            return;
        };
        let data = NSData::with_bytes(&bytes);
        let Ok(player) = (unsafe { AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data) }) else {
            tracing::info!(%file, "a sound of the scene cannot be played");
            self.unavailable.insert(index);
            return;
        };
        unsafe {
            player.setVolume(level);
            if count == 1 && sound.playlist == Playlist::Loop {
                player.setNumberOfLoops(ENDLESS);
            }
            if !player.play() {
                self.retry_file = Some(index);
                self.resting = Instant::now().checked_add(RETRY);
                return;
            }
        }
        self.paused = false;
        self.resting = None;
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
            if resume_paused(&mut self.paused, &mut self.resting, Instant::now(), || unsafe { player.play() }) {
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
            self.resting = (sound.playlist == Playlist::Random).then(|| Instant::now().checked_add(rest)).flatten();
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
            let voice = self.list.entry(sound.object).or_default();
            voice.present = true;
            voice.update(&sound, volume, renderer);
        }
        self.list.retain(|_, voice| std::mem::take(&mut voice.present));
    }

    pub fn pause(&mut self) {
        self.list.values_mut().for_each(Voice::pause);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_tracks_do_not_end_the_playlist_or_retry_forever() {
        let mut voice = Voice::default();
        for mode in [Playlist::Loop, Playlist::Random, Playlist::Single] {
            voice.unavailable.clear();
            voice.turn = 0;
            assert_eq!(voice.next_file(mode, 3, 0.0), Some(0));
            voice.unavailable.insert(0);
            assert_eq!(voice.next_file(mode, 3, 0.0), Some(1));
            voice.unavailable.insert(1);
            assert_eq!(voice.next_file(mode, 3, 0.0), Some(2));
            voice.unavailable.insert(2);
            assert_eq!(voice.next_file(mode, 3, 0.0), None);
        }
    }

    #[test]
    fn unavailable_audio_output_retries_the_original_random_track_and_paused_player() {
        let mut voice = Voice::default();
        let file = voice.next_file(Playlist::Random, 3, 0.0).unwrap();
        voice.retry_file = Some(file);
        assert_eq!(voice.next_file(Playlist::Random, 3, 1.0), Some(file));
        assert_eq!(voice.next_file(Playlist::Random, 3, 1.0), Some(2));

        let now = Instant::now();
        let (mut paused, mut wait) = (true, None);
        assert!(resume_paused(&mut paused, &mut wait, now, || false));
        assert!(paused);
        assert!(resume_paused(&mut paused, &mut wait, now + RETRY / 2, || panic!("too early")));
        assert!(resume_paused(&mut paused, &mut wait, now + RETRY, || true));
        assert!(!paused && wait.is_none());
        assert!(!resume_paused(&mut paused, &mut wait, now + RETRY, || panic!("already playing")));
    }

    #[test]
    fn playlists_choose_their_next_sound() {
        let order: Vec<usize> = (0..5).map(|turn| pick(Playlist::Loop, turn, 3, 0.9)).collect();
        assert_eq!(order, [0, 1, 2, 0, 1]);
        assert_eq!(pick(Playlist::Random, 7, 3, 0.0), 0);
        assert_eq!(pick(Playlist::Random, 7, 3, 1.0), 2);
        assert!((0.0..=1.0).contains(&chance()));
    }
}
