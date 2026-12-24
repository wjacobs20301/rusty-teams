use std::ops::Range;

use gpui_kit::*;

use super::{StripLoader, emoji_presentation, resolve, still_image_url};
use crate::emoji::fluent;
use crate::render::{elements::emoji_glyph_ranges, paint_inline_frames};
use crate::theme;

/// Keep the original text and its caret stops, even while pictures are loading.
pub fn paint_draft(
    text: &str,
    bounds: &dyn Fn(Range<usize>) -> Option<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    for range in emoji_glyph_ranges(text) {
        if let Some(rect) = bounds(range.clone()) {
            paint(&text[range], rect, true, window, cx);
        }
    }
}

pub fn picture(glyph: &str, side: f32) -> impl IntoElement {
    tile(glyph, side, true)
}

/// Grids can show hundreds of cells. Fetch animation strips only on hover.
pub fn thumbnail(glyph: &str, side: f32) -> impl IntoElement {
    tile(glyph, side, false)
}

fn tile(glyph: &str, side: f32, animate: bool) -> impl IntoElement {
    let glyph = emoji_presentation(glyph);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let play = animate || bounds.contains(&window.mouse_position());
            paint(&glyph, bounds, play, window, cx);
        },
    )
    .size(px(side))
    .flex_none()
}

fn paint(glyph: &str, bounds: Bounds<Pixels>, play: bool, window: &mut Window, cx: &mut App) {
    if !bounds.intersects(&window.content_mask().bounds) {
        return;
    }
    let side = bounds.size.width.min(bounds.size.height);
    let center = point(bounds.center().x, bounds.top());
    let images = if play && !cx.reduce_motion() && window.is_window_active() {
        resolve(None, glyph).and_then(|emoji| {
            window.use_asset::<StripLoader>(&emoji.strip_source(), cx)
        })
    } else {
        None
    };
    let image = match images {
        Some(Ok(strip)) => Some(strip.animated.clone()),
        _ => still_image_url(glyph)
            .map(|url| Resource::Uri(url.into()))
            .or_else(|| fluent::picture_path(glyph).map(|path| Resource::Embedded(path.into())))
            .and_then(|source| window.use_asset::<ImgResourceLoader>(&source, cx)?.ok()),
    };
    if let Some(image) = image
        && paint_inline_frames(image, center, bounds.size.height, side, window, cx)
    {
        return;
    }

    // Offline, loading or missing from both catalogs.
    let style = window.text_style();
    let run = TextRun {
        len: glyph.len(),
        font: Font {
            family: theme::EMOJI_FONT_FAMILY.into(),
            ..style.font()
        },
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(glyph.to_owned().into(), side, &[run], None);
    let _ = line.paint(
        bounds.origin,
        bounds.size.height,
        TextAlign::Center,
        Some(bounds.size.width),
        window,
        cx,
    );
}
