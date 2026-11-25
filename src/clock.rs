//! The wall clock, read one way on every target.
//!
//! A record and an event log note the time of day they began, and the HTTP
//! transport mixes it into its client id. On the desktop that is
//! [`SystemTime::now`]. In a browser the standard library has no clock and
//! panics when asked, so with the `browser` feature on `wasm32` the time is
//! JavaScript's `Date.now()`, the milliseconds since the Unix epoch, as a
//! [`SystemTime`] like any other. A `wasm32` build without the feature reads
//! the standard library's clock, and is not a build for a page.

use std::time::SystemTime;

/// The time of day now, by the wall clock.
#[cfg(not(all(target_arch = "wasm32", feature = "browser")))]
pub(crate) fn now() -> SystemTime {
    SystemTime::now()
}

/// The time of day now, by the wall clock: `Date.now()`, in whole
/// milliseconds.
#[cfg(all(target_arch = "wasm32", feature = "browser"))]
pub(crate) fn now() -> SystemTime {
    use std::time::{Duration, UNIX_EPOCH};

    // Milliseconds since 1970, which a page's clock is past; a fraction is
    // dropped.
    let millis = js_sys::Date::now().max(0.0) as u64;
    UNIX_EPOCH + Duration::from_millis(millis)
}
