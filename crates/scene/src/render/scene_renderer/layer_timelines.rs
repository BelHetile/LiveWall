use super::SceneRenderer;
use super::layer::{LayerState, LayerValues};
use crate::doc::{DynamicValue, SceneObject};
use crate::render::timeline::{TimelineMode, TimelineTrack};

#[derive(Default)]
pub(super) struct LayerTimelines {
    pub(super) visible: Option<(TimelineTrack, bool)>,
    pub(super) alpha: Option<(TimelineTrack, f32)>,
    pub(super) color: Option<(TimelineTrack, [f32; 3])>,
    pub(super) origin: Option<(TimelineTrack, [f32; 3])>,
    pub(super) scale: Option<(TimelineTrack, [f32; 3])>,
    pub(super) angles: Option<(TimelineTrack, [f32; 3])>,
}

impl LayerTimelines {
    pub(super) fn from_object(obj: &SceneObject, values: &LayerValues) -> Self {
        let parse = |dv: Option<&DynamicValue>| -> Option<TimelineTrack> {
            let dv = dv?;
            let anim = dv.animation_json()?;
            let track = TimelineTrack::from_animation_json(anim)?;
            if track.mode() == TimelineMode::Single
                && dv
                    .script_binding()
                    .is_some_and(|(src, _)| src.contains("getAnimation"))
            {
                return None;
            }
            return Some(track);
        };
        return Self {
            visible: parse(obj.visible.as_ref()).map(|t| (t, values.visible)),
            alpha: parse(obj.alpha.as_ref()).map(|t| (t, values.alpha)),
            color: parse(obj.color.as_ref()).map(|t| (t, values.color)),
            origin: parse(obj.origin.as_ref()).map(|t| (t, values.origin)),
            scale: parse(obj.scale.as_ref()).map(|t| (t, values.scale)),
            angles: parse(obj.angles.as_ref()).map(|t| (t, values.angles)),
        };
    }

    pub(super) const fn has_any(&self) -> bool {
        return self.visible.is_some()
            || self.alpha.is_some()
            || self.color.is_some()
            || self.origin.is_some()
            || self.scale.is_some()
            || self.angles.is_some();
    }
}

impl LayerState {
    fn step_timelines(&self, time_sec: f32) {
        let timelines = &self.timelines;
        if let Some((t, base)) = &timelines.visible {
            let v = t.eval_f32(time_sec, if *base { 1.0 } else { 0.0 });
            self.visible.set(v >= 0.5);
        }
        if let Some((t, base)) = &timelines.alpha {
            self.alpha.set(t.eval_f32(time_sec, *base).clamp(0.0, 1.0));
        }
        for (timeline, cell) in [
            (&timelines.color, &self.color),
            (&timelines.origin, &self.origin),
            (&timelines.scale, &self.scale),
            (&timelines.angles, &self.angles),
        ] {
            if let Some((t, base)) = timeline {
                cell.set(t.eval_vec3(time_sec, *base));
            }
        }
    }
}

impl SceneRenderer {
    pub(super) fn step_layer_timelines(&self, time_sec: f32) {
        for node in &self.nodes {
            node.state().step_timelines(time_sec);
        }
    }
}
