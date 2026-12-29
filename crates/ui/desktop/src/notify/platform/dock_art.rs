use image::{ImageFormat, RgbaImage, imageops};
use std::io::Cursor;

/// Match the bundle's 824 points of artwork in a 1024-point square.
/// Keep the full-bleed artwork in the menu bar and settings.
pub(super) fn padded_icon(png: &[u8]) -> image::ImageResult<Vec<u8>> {
    let source = image::load_from_memory(png)?.into_rgba8();
    let margin = (source.width() * 100 + 412) / 824;
    let mut canvas = RgbaImage::new(source.width() + 2 * margin, source.height() + 2 * margin);
    imageops::replace(&mut canvas, &source, margin.into(), margin.into());
    let mut out = Cursor::new(Vec::new());
    canvas.write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// The Dock is process-wide. Account changes and unread events arrive separately.
#[derive(Default)]
pub(super) struct DockArt {
    pub(super) accent: Option<Vec<u8>>,
    pub(super) label: Option<String>,
}

impl DockArt {
    pub(super) fn render(&self, original: &[u8], bundled: bool) -> Option<Vec<u8>> {
        let base = self.accent.as_deref().unwrap_or(original);
        if let Some(label) = &self.label
            && let Some(png) = crate::notify::badge::icon_with_count(base, label)
        {
            return Some(png);
        }
        // Restore the signed bundle artwork only for an unbadged default icon.
        (self.accent.is_some() || !bundled).then(|| base.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_base::app_icon::AppIcon;

    #[test]
    fn dock_art_keeps_the_accent_and_count_across_independent_changes() {
        let red = include_bytes!("../../../../../app/assets/icon/teams-rust-macos-1024.png");
        let blue = padded_icon(&AppIcon::Accent(0x5b5fc7).png()).unwrap();
        let mut art = DockArt::default();
        assert!(art.render(red, true).is_none());
        art.accent = Some(blue.clone());
        assert_eq!(art.render(red, true).unwrap(), blue);
        art.label = Some("1".into());
        let badged = art.render(red, true).unwrap();
        assert_eq!(
            badged,
            crate::notify::badge::icon_with_count(&blue, "1").unwrap()
        );
        art.accent = None;
        assert_eq!(
            art.render(red, true),
            crate::notify::badge::icon_with_count(red, "1")
        );
        art.accent = Some(blue.clone());
        art.label = None;
        assert_eq!(art.render(red, true).unwrap(), blue);
    }

    #[test]
    fn blue_matches_bundled_dock_footprint() {
        let blue = padded_icon(&AppIcon::Accent(0x5b5fc7).png()).unwrap();
        let red = include_bytes!("../../../../../app/assets/icon/teams-rust-macos-1024.png");
        let bounds = |png: &[u8]| {
            let image = image::load_from_memory(png).unwrap().into_rgba8();
            let mut edges = [1_f32; 4];
            for (x, y, p) in image.enumerate_pixels() {
                if p[3] >= 128 {
                    let gaps = [x, y, image.width() - 1 - x, image.height() - 1 - y];
                    for (edge, gap) in edges.iter_mut().zip(gaps) {
                        *edge = edge.min(gap as f32 / image.width() as f32);
                    }
                }
            }
            edges
        };
        for (a, b) in bounds(&blue).into_iter().zip(bounds(red)) {
            assert!((a - b).abs() < 0.002);
        }
    }
}
