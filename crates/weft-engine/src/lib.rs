//! Windowless runtime engine for Weft components.
//!
//! This crate is workspace-internal and windowless: it owns component instantiation,
//! reactive evaluation and string memory budgets, frame preparation, committed-input
//! coordination, and hot-reload state migration without depending on any windowing,
//! GPU, or font stack. Text measurement is injected by the host.
//!
//! Its API is not stable, and there is no embedding API until a second host exists
//! (M2.5 plan decision).

mod coordinator;
mod frame;
mod live;
mod reload;
mod value;

#[cfg(test)]
mod baseline_tests;
#[cfg(test)]
mod callback_tests;
#[cfg(test)]
mod checklist_tests;
#[cfg(test)]
mod component_tests;
#[cfg(test)]
mod context_tests;
#[cfg(test)]
mod control_flow_tests;
#[cfg(test)]
mod data_tests;
#[cfg(test)]
mod default_budget_tests;
#[cfg(test)]
mod flex_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod option_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod theme_tests;

use std::io::{self, Write};

pub use coordinator::{
    drive_window_redraw, AppExit, FrameCoordinator, RedrawHost, RenderStepOutcome,
};
#[cfg(feature = "test-support")]
pub use frame::{build_frame, HitButton};
pub use frame::{
    prepare_frame, PreparedFrame, PreparedNode, ResolvedBorder, ResolvedNodeStyle,
    DEFAULT_MAX_FRAME_TEXT_BYTES,
};
pub use live::LiveComponent;
pub use reload::{ReloadUpdate, Revision};
pub use value::ThemeIdentity;

pub(crate) fn write_diag_safe(writer: &mut impl Write, message: &str) {
    match writeln!(writer, "{message}") {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
        Err(_) => {}
    }
}
