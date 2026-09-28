//! What to capture: a monitor, a window, or a region of one.
//!
//! # Region capture, precisely
//!
//! Windows Graphics Capture has no region primitive. It hands out whole items
//! — a monitor (`IGraphicsCaptureItemInterop::CreateForMonitor`) or a window
//! (`CreateForWindow`) — and `windows-capture` 2.0.1 adds no cropping API of
//! its own beyond `Frame::buffer_crop`, a sub-rectangle of an already
//! captured item. A region is therefore implemented here as *capture the
//! enclosing item, then crop the pixels*.
//!
//! The cost is the coordinate space. A region is expressed in the **item's own**
//! pixel coordinates, because mapping a virtual-desktop rectangle onto an item
//! needs the item's screen rect, and `windows-capture` 2.0.1 exposes that only
//! for windows (`Window::rect`) — not for monitors. `tests/architecture/
//! forbidden_imports.rs` reserves `windows_sys::` to `wind-platform`, so this
//! crate cannot call `GetMonitorInfoW` to close that gap itself. A
//! monitor-anchored desktop rectangle is a **reported gap**, not a silent
//! reinterpretation: [`ScreenTarget::Region`] takes an explicit item plus a
//! rect in that item's frame, and an out-of-bounds rect is an error.

use super::frame::RegionRect;

/// Which capture item a target names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemTarget {
    /// A monitor by one-based index, matching `Monitor::from_index`.
    Monitor { index: usize },
    /// A window by its raw `HWND` value.
    Window { hwnd: usize },
}

impl ItemTarget {
    pub fn describe(&self) -> String {
        match self {
            ItemTarget::Monitor { index } => format!("monitor #{index}"),
            ItemTarget::Window { hwnd } => format!("window hwnd 0x{hwnd:x}"),
        }
    }
}

/// The capture target. The three variants map one-to-one onto
/// `crate::control::TargetKind`; nothing is collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenTarget {
    /// The whole monitor.
    Monitor { index: usize },
    /// The whole window.
    Window { hwnd: usize },
    /// A sub-rectangle of `item`, in that item's own pixel coordinates.
    Region { item: ItemTarget, rect: RegionRect },
}

impl ScreenTarget {
    pub fn monitor(index: usize) -> Self {
        ScreenTarget::Monitor { index }
    }

    pub fn window(hwnd: usize) -> Self {
        ScreenTarget::Window { hwnd }
    }

    pub fn region(item: ItemTarget, rect: RegionRect) -> Self {
        ScreenTarget::Region { item, rect }
    }

    /// The item that will actually be captured. A region still captures its
    /// whole item; the crop happens while the pixels are copied.
    pub fn item(&self) -> ItemTarget {
        match self {
            ScreenTarget::Monitor { index } => ItemTarget::Monitor { index: *index },
            ScreenTarget::Window { hwnd } => ItemTarget::Window { hwnd: *hwnd },
            ScreenTarget::Region { item, .. } => *item,
        }
    }

    /// The region this target crops out, or `None` for a whole item.
    pub fn region_rect(&self) -> Option<RegionRect> {
        match self {
            ScreenTarget::Region { rect, .. } => Some(*rect),
            _ => None,
        }
    }

    /// The expected frame size, if the target states it. A monitor's size is
    /// only known after the item is opened, so this is `None` there.
    pub fn expected_size(&self) -> Option<(u32, u32)> {
        self.region_rect().map(|rect| (rect.width, rect.height))
    }

    pub fn describe(&self) -> String {
        match self {
            ScreenTarget::Monitor { index } => ItemTarget::Monitor { index: *index }.describe(),
            ScreenTarget::Window { hwnd } => ItemTarget::Window { hwnd: *hwnd }.describe(),
            ScreenTarget::Region { item, rect } => format!(
                "{} region ({},{}) {}x{}",
                item.describe(),
                rect.x,
                rect.y,
                rect.width,
                rect.height
            ),
        }
    }
}

/// The frame budget for one segment: how many frames the consumer will take,
/// and how long it will wait. Both bounds exist because a static screen
/// produces almost no frames, and an unpaced source would never stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameBudget {
    pub max_frames: u64,
    pub max_duration_ms: u64,
}

impl FrameBudget {
    /// A budget for `duration_ms` of capture at `fps`.
    pub fn for_duration(fps: u32, duration_ms: u64) -> Self {
        let fps = fps.max(1) as u64;
        Self {
            max_frames: fps.saturating_mul(duration_ms) / 1_000,
            max_duration_ms: duration_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_target_variants_stay_distinct() {
        let monitor = ScreenTarget::monitor(1);
        let window = ScreenTarget::window(0x1234);
        let rect = RegionRect::new(5, 6, 7, 8).unwrap();
        let region = ScreenTarget::region(ItemTarget::Monitor { index: 2 }, rect);

        assert_ne!(monitor, window);
        assert_ne!(monitor, region);
        assert_eq!(monitor.item(), ItemTarget::Monitor { index: 1 });
        assert_eq!(window.item(), ItemTarget::Window { hwnd: 0x1234 });
        assert_eq!(region.item(), ItemTarget::Monitor { index: 2 });
        assert_eq!(region.region_rect(), Some(rect));
        assert_eq!(monitor.region_rect(), None, "a whole monitor has no crop");
    }

    #[test]
    fn only_a_region_states_its_frame_size_up_front() {
        let rect = RegionRect::new(0, 0, 640, 480).unwrap();
        assert_eq!(
            ScreenTarget::region(ItemTarget::Monitor { index: 1 }, rect).expected_size(),
            Some((640, 480))
        );
        assert_eq!(ScreenTarget::monitor(1).expected_size(), None);
        assert_eq!(ScreenTarget::window(9).expected_size(), None);
    }

    #[test]
    fn a_described_target_names_its_item_and_its_rect() {
        let rect = RegionRect::new(10, 20, 30, 40).unwrap();
        let described = ScreenTarget::region(ItemTarget::Window { hwnd: 0xdead }, rect).describe();
        assert!(described.contains("window hwnd 0xdead"), "{described}");
        assert!(described.contains("(10,20) 30x40"), "{described}");
        assert!(ScreenTarget::monitor(2).describe().contains("monitor #2"));
    }

    #[test]
    fn a_frame_budget_is_the_frame_count_of_the_requested_span() {
        let budget = FrameBudget::for_duration(60, 5_000);
        assert_eq!(budget.max_frames, 300);
        assert_eq!(budget.max_duration_ms, 5_000);
        // A zero frame rate is clamped to 1, so the budget is still non-empty
        // and the duration bound remains the real one.
        assert_eq!(FrameBudget::for_duration(0, 1_000).max_frames, 1);
        assert_eq!(FrameBudget::for_duration(0, 1_000).max_duration_ms, 1_000);
    }
}
