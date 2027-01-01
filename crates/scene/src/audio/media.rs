use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaPlaybackState {
    #[default]
    Stopped = 0,
    Playing = 1,
    Paused = 2,
}

impl MediaPlaybackState {
    pub const fn as_we_u32(self) -> u32 {
        return self as u32;
    }
}

#[derive(Debug, Clone, Default)]
pub struct MediaMetadataSnapshot {
    pub title: String,
    pub artist: String,
    pub sub_title: String,
    pub album_title: String,
    pub album_artist: String,
    pub genres: String,
    pub content_type: String,
    pub source_app_id: String,
    pub state: MediaPlaybackState,
    pub position_sec: f64,
    pub duration_sec: f64,
    pub thumbnail_bytes: Option<Arc<[u8]>>,
    pub thumbnail_rev: u64,
    pub has_thumbnail: bool,
    pub primary_color: [f32; 3],
    pub secondary_color: [f32; 3],
    pub tertiary_color: [f32; 3],
    pub text_color: [f32; 3],
    pub high_contrast_color: [f32; 3],
}

impl PartialEq for MediaMetadataSnapshot {
    fn eq(&self, other: &Self) -> bool {
        return self.title == other.title
            && self.artist == other.artist
            && self.sub_title == other.sub_title
            && self.album_title == other.album_title
            && self.album_artist == other.album_artist
            && self.genres == other.genres
            && self.content_type == other.content_type
            && self.source_app_id == other.source_app_id
            && self.state == other.state
            && self.position_sec == other.position_sec
            && self.duration_sec == other.duration_sec
            && self.thumbnail_rev == other.thumbnail_rev
            && self.has_thumbnail == other.has_thumbnail
            && self.thumbnail_bytes.as_deref() == other.thumbnail_bytes.as_deref()
            && self.primary_color == other.primary_color
            && self.secondary_color == other.secondary_color
            && self.tertiary_color == other.tertiary_color
            && self.text_color == other.text_color
            && self.high_contrast_color == other.high_contrast_color;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_state_matches_scene_script_protocol() {
        assert_eq!(MediaPlaybackState::Stopped.as_we_u32(), 0);
        assert_eq!(MediaPlaybackState::Playing.as_we_u32(), 1);
        assert_eq!(MediaPlaybackState::Paused.as_we_u32(), 2);
    }
}
