use std::cell::Cell;

use objc2::{AnyThread, MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSApplication, NSDockTile, NSImage};
use objc2_foundation::{NSBundle, NSData, NSString};

/// The artwork of the bundle icon, with the margin macOS icons have.
const DOCK_ICON_PNG: &[u8] =
    include_bytes!("../../../../../app/assets/icon/teams-rust-macos-1024.png");

/// macOS does not show the label of the Dock tile for the installed app, although it accepts it
/// (#1207). There the count is drawn into the icon.
pub struct LauncherBadge {
    tile: Retained<NSDockTile>,
    count: Cell<usize>,
    drawn: bool,
}

impl LauncherBadge {
    pub fn start(initial: usize) -> Self {
        let mtm = MainThreadMarker::new().expect("the notification center runs on the main thread");
        let tile = NSApplication::sharedApplication(mtm).dockTile();
        Self::new(tile, initial, is_bundled())
    }

    fn new(tile: Retained<NSDockTile>, initial: usize, drawn: bool) -> Self {
        let badge = Self {
            tile,
            count: Cell::new(initial),
            drawn,
        };
        badge.show(initial);
        badge
    }

    fn show(&self, count: usize) {
        if self.drawn {
            draw_into_icon(count);
        } else {
            self.tile
                .setBadgeLabel(text(count).map(|text| NSString::from_str(&text)).as_deref());
        }
    }

    pub fn set_count(&self, count: usize) {
        if self.count.replace(count) != count {
            self.show(count);
        }
    }
}

impl Drop for LauncherBadge {
    fn drop(&mut self) {
        self.show(0);
    }
}

pub fn is_bundled() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

thread_local! {
    static ART: std::cell::RefCell<super::dock_art::DockArt> = Default::default();
}

fn redraw(change: impl FnOnce(&mut super::dock_art::DockArt)) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let png = ART.with_borrow_mut(|art| {
        change(art);
        art.render(DOCK_ICON_PNG, is_bundled())
    });
    let image =
        png.and_then(|bytes| NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes)));
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(image.as_deref()) };
}

pub fn set_dock_icon(png: &[u8]) {
    let accent = if png == app_base::app_icon::ORIGINAL {
        None
    } else {
        let Ok(padded) = super::dock_art::padded_icon(png) else {
            return;
        };
        Some(padded)
    };
    redraw(|art| art.accent = accent);
}

fn draw_into_icon(count: usize) {
    redraw(|art| art.label = text(count));
}

fn text(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=99 => Some(count.to_string()),
        _ => Some("99+".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_badge_tracks_the_full_count_and_clears_when_detached() {
        let tile = NSDockTile::new();
        let text = || tile.badgeLabel().map(|s| s.to_string()).unwrap_or_default();
        let badge = LauncherBadge::new(tile.clone(), 7, false);
        assert_eq!(text(), "7");
        for (count, expected) in [
            (0, ""),
            (9, "9"),
            (10, "10"),
            (99, "99"),
            (100, "99+"),
            (1, "1"),
        ] {
            badge.set_count(count);
            assert_eq!(text(), expected);
        }
        drop(badge);
        assert_eq!(text(), "");
    }
}
