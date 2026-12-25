//! Opens the window in the middle of the screen, small enough to show all of
//! it. Otherwise Windows picks the place and cuts off the bottom on a screen
//! that is hardly taller than the window, such as 1080p scaled to 125 %.

use iced::{Point, Size, Task, window};

pub const SIZE: Size = Size::new(1080.0, 790.0);
pub const MIN: Size = Size::new(900.0, 680.0);

/// iced only knows the whole screen and the size without the title bar.
const TASKBAR: f32 = 48.0;
const TITLE_BAR: f32 = 32.0;

/// `size` on `monitor`, down to the smallest size the layout supports.
fn fit(size: Size, monitor: Size) -> Size {
    Size::new(
        size.width.min(monitor.width).max(MIN.width),
        size.height
            .min(monitor.height - TASKBAR - TITLE_BAR)
            .max(MIN.height),
    )
}

/// Where a window of `size` opens, counting the size [`shrink`] gives it.
/// The title bar always stays on the screen.
pub fn position(size: Size, monitor: Size) -> Point {
    let size = fit(size, monitor);
    Point::new(
        ((monitor.width - size.width) / 2.0).max(0.0),
        ((monitor.height - TASKBAR - TITLE_BAR - size.height) / 2.0).max(0.0),
    )
}

/// The screen is known only once the window is open.
pub fn shrink<T: Send + 'static>() -> Task<T> {
    window::latest().and_then(|id| {
        window::monitor_size(id).and_then(move |monitor| {
            window::size(id).then(move |size| {
                let fitted = fit(size, monitor);
                if fitted.width < size.width || fitted.height < size.height {
                    window::resize(id, fitted)
                } else {
                    Task::none()
                }
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_window_opens_on_the_screen() {
        // 1080p at 100 %, 125 % and a 1366x768 screen.
        for (width, height) in [(1920.0, 1080.0), (1536.0, 864.0), (1366.0, 768.0)] {
            let monitor = Size::new(width, height);
            let size = fit(SIZE, monitor);
            let at = position(SIZE, monitor);
            assert!(at.x >= 0.0 && at.x + size.width <= width);
            assert!(at.y >= 0.0 && at.y + TITLE_BAR + size.height <= height - TASKBAR);
        }
        assert_eq!(fit(SIZE, Size::new(1920.0, 1080.0)), SIZE);
    }

    #[test]
    fn a_screen_below_the_smallest_size_keeps_the_title_bar_visible() {
        let monitor = Size::new(800.0, 600.0);
        assert_eq!(fit(SIZE, monitor), MIN);
        assert_eq!(position(SIZE, monitor), Point::ORIGIN);
    }
}
