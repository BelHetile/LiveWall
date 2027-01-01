use std::cell::RefCell;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2_foundation::{NSDate, NSString, NSTimeZone};
use rquickjs::{Ctx, Function, TypedArray};

use crate::script::values::{MeshEdit, MeshOp};

pub(super) type MeshQueue = Rc<RefCell<Vec<MeshOp>>>;

pub(super) fn install_mesh_functions<'js>(
    ctx: &Ctx<'js>,
    queue: MeshQueue,
) -> rquickjs::Result<()> {
    let drops = Rc::clone(&queue);
    let shape = Function::new(
        ctx.clone(),
        move |mesh: u32,
              shape: usize,
              edit: u32,
              vertices: Option<TypedArray<'js, f32>>,
              indices: Option<TypedArray<'js, u32>>,
              format: Option<String>,
              material: Option<String>| {
            queue.borrow_mut().push(MeshOp::Shape {
                mesh,
                shape,
                edit: match edit {
                    0 => MeshEdit::Apply,
                    1 => MeshEdit::Replace,
                    _ => MeshEdit::Remove,
                },
                vertices: vertices.and_then(|array| {
                    let (items, _) = unsafe { array.as_bytes() }?.as_chunks::<4>();
                    return Some(items.iter().map(|b| f32::from_ne_bytes(*b)).collect());
                }),
                indices: indices.and_then(|array| {
                    let (items, _) = unsafe { array.as_bytes() }?.as_chunks::<4>();
                    return Some(items.iter().map(|b| u32::from_ne_bytes(*b)).collect());
                }),
                format,
                material,
            });
        },
    )?;
    let drop_mesh = Function::new(ctx.clone(), move |mesh: u32| {
        drops.borrow_mut().push(MeshOp::Drop(mesh));
    })?;
    ctx.globals().set("__weMeshShape", shape)?;
    return ctx.globals().set("__weMeshDrop", drop_mesh);
}

fn named_time_zone(name: &str) -> Option<Retained<NSTimeZone>> {
    if name.is_empty() {
        return Some(NSTimeZone::localTimeZone());
    }
    let zone = NSString::from_str(name);
    return NSTimeZone::timeZoneWithName(&zone);
}

pub(super) fn install_time_zone_functions(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    let offset = Function::new(ctx.clone(), |name: String, epoch_ms: f64| -> f64 {
        if !epoch_ms.is_finite() {
            return f64::NAN;
        }
        let Some(zone) = named_time_zone(&name) else {
            return f64::NAN;
        };
        let date = NSDate::dateWithTimeIntervalSince1970(epoch_ms / 1000.0);
        return zone.secondsFromGMTForDate(&date) as f64;
    })?;
    let abbreviation = Function::new(
        ctx.clone(),
        |name: String, epoch_ms: f64| -> Option<String> {
            if !epoch_ms.is_finite() {
                return None;
            }
            let zone = named_time_zone(&name)?;
            let date = NSDate::dateWithTimeIntervalSince1970(epoch_ms / 1000.0);
            return zone.abbreviationForDate(&date).map(|text| text.to_string());
        },
    )?;
    let local_name = Function::new(ctx.clone(), || -> String {
        return NSTimeZone::localTimeZone().name().to_string();
    })?;
    ctx.globals().set("__weTimeZoneOffset", offset)?;
    ctx.globals()
        .set("__weTimeZoneAbbreviation", abbreviation)?;
    return ctx.globals().set("__weLocalTimeZoneName", local_name);
}
