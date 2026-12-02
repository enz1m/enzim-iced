// Modified by enzUI contributors. See FORK.md.
//! How far shaped glyphs can paint beyond their line.
use super::cosmic_text::{Buffer, FontSystem, LayoutRun, fontdb};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

/// Extra reach, as a fraction of the font size, allowed for a variable font
/// drawn at another weight: its header bounds describe the default instance.
const VARIABLE_WEIGHT_REACH: f32 = 0.1;

/// The vertical span a layout run's glyphs can paint, in buffer units from
/// the top of the buffer: its line box, grown to cover every glyph's font
/// bounds placed where the glyph sits, mark offsets included.
///
/// The span excludes rasterization rounding, under two physical pixels on
/// each side. Returns `None` when a glyph's font is not in `fonts`.
pub fn run_span(run: &LayoutRun<'_>, fonts: &mut FontSystem) -> Option<(f32, f32)> {
    span(run, |id, weight| font_reach(fonts, id, weight))
}

/// Face reaches measured from the shared font system, by face and weight.
/// A loaded face never changes, so lines can be measured from these while
/// another thread holds the shared font system.
static SHARED_REACHES: Mutex<BTreeMap<(fontdb::ID, u16), Reach>> = Mutex::new(BTreeMap::new());

fn shared_reaches() -> MutexGuard<'static, BTreeMap<(fontdb::ID, u16), Reach>> {
    SHARED_REACHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// [`run_span`] for a run shaped by the shared font system, which `fonts`
/// is when the caller holds it. Faces measured before are not measured
/// again, so the span does not depend on holding the font system; `None`
/// when a face was never measured and `fonts` is not given.
pub fn shared_run_span(
    run: &LayoutRun<'_>,
    mut fonts: Option<&mut FontSystem>,
) -> Option<(f32, f32)> {
    let mut reaches = shared_reaches();
    span(run, |id, weight| {
        if let Some(reach) = reaches.get(&(id, weight.0)) {
            return Some(*reach);
        }
        let reach = font_reach(fonts.as_deref_mut()?, id, weight)?;
        let _ = reaches.insert((id, weight.0), reach);
        Some(reach)
    })
}

/// Measures the faces of the visible runs of a buffer shaped by the shared
/// font system, so [`shared_run_span`] can span them without it.
pub fn remember_shared(buffer: &Buffer, fonts: &mut FontSystem) {
    for run in buffer.layout_runs() {
        let _ = shared_run_span(&run, Some(&mut *fonts));
    }
}

fn span(
    run: &LayoutRun<'_>,
    mut font_reach: impl FnMut(fontdb::ID, fontdb::Weight) -> Option<Reach>,
) -> Option<(f32, f32)> {
    let mut top = run.line_top;
    let mut bottom = run.line_top + run.line_height;
    let mut face: Option<(fontdb::ID, fontdb::Weight, Reach)> = None;

    for glyph in run.glyphs {
        let reach = match face {
            Some((id, weight, reach)) if id == glyph.font_id && weight == glyph.font_weight => {
                reach
            }
            _ => {
                let reach = font_reach(glyph.font_id, glyph.font_weight)?;
                face = Some((glyph.font_id, glyph.font_weight, reach));
                reach
            }
        };
        let baseline = run.line_y + glyph.y - glyph.font_size * glyph.y_offset;
        top = top.min(baseline - reach.above * glyph.font_size);
        bottom = bottom.max(baseline + reach.below * glyph.font_size);
    }

    Some((top, bottom))
}

/// How far a font's glyphs reach above and below the baseline, per unit of
/// font size.
#[derive(Debug, Clone, Copy)]
struct Reach {
    above: f32,
    below: f32,
}

fn font_reach(fonts: &mut FontSystem, id: fontdb::ID, weight: fontdb::Weight) -> Option<Reach> {
    let font = fonts.get_font(id, weight)?;
    let metrics = font.metrics();
    let em = f32::from(metrics.units_per_em);
    if em <= 0.0 {
        return None;
    }
    let (high, low) = metrics
        .bounds
        .map_or((metrics.ascent, metrics.descent), |bounds| {
            (
                bounds.y_max.max(metrics.ascent),
                bounds.y_min.min(metrics.descent),
            )
        });
    let slack = if font
        .as_swash()
        .variations()
        .find_by_tag(u32::from_be_bytes(*b"wght"))
        .is_some()
    {
        VARIABLE_WEIGHT_REACH
    } else {
        0.0
    };

    Some(Reach {
        above: (high / em).max(0.0) + slack,
        below: (-low / em).max(0.0) + slack,
    })
}
