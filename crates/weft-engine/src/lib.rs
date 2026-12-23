//! Windowless runtime engine for Weft components.
//!
//! This crate is workspace-internal and windowless: it owns component instantiation,
//! reactive evaluation and string memory budgets, frame preparation, committed-input
//! coordination, and hot-reload state migration without depending on any windowing,
//! GPU, or font stack. Text measurement is injected by the host.
//!
//! Its API is not stable. The experimental public embedding API lives in `weft-host`
//! (RFC 0010), which drives this crate.

mod coordinator;
mod frame;
mod host;
mod input;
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
mod conditional_tests;
#[cfg(test)]
mod context_tests;
#[cfg(test)]
mod control_flow_tests;
#[cfg(test)]
mod data_tests;
#[cfg(test)]
mod default_budget_tests;
#[cfg(test)]
mod effects_tests;
#[cfg(test)]
mod flex_tests;
#[cfg(test)]
mod focus_tests;
#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod node_tests;
#[cfg(test)]
mod option_tests;
#[cfg(test)]
mod reload_tests;
#[cfg(test)]
mod scroll_view_tests;
#[cfg(test)]
mod stage_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_input_editing_tests;
#[cfg(test)]
mod text_input_ime_tests;
#[cfg(test)]
mod text_input_tests;
#[cfg(test)]
mod theme_tests;

use std::io::{self, Write};

pub use coordinator::{
    drive_viewport_redraw, drive_window_redraw, AppExit, FrameCoordinator, RedrawHost,
    RenderStepOutcome,
};
#[cfg(feature = "test-support")]
pub use frame::{build_frame, HitButton};
pub use frame::{
    prepare_frame, CommittedNode, FrameStage, PreparedFrame, PreparedNode, ResolvedBorder,
    ResolvedFill, ResolvedGradient, ResolvedNodeStyle, ResolvedShadow,
    DEFAULT_MAX_FRAME_TEXT_BYTES,
};
pub use host::{
    check_host_binding, check_host_write, release_host_value, release_host_write, HostError,
    HostEvent, HostSetup, HostValue, HostWrite, PatchOp, PathStep, RuntimeError,
    RuntimeErrorBuffer, RuntimeErrorSink, MAX_HOST_EVENTS, MAX_HOST_EVENT_CELLS,
    MAX_HOST_EVENT_STRING_BYTES,
};
#[cfg(feature = "test-support")]
pub use input::FakeTextQuery;
pub use input::{
    ImeEvent, Key, KeyOutcome, KeyPress, Modifiers, PointerCursor, TextQuery, WheelDelta,
    MAX_IME_PREEDIT_BYTES,
};
pub use live::LiveComponent;
pub use reload::{ReloadUpdate, Revision};
pub use value::ThemeIdentity;

pub(crate) fn write_diag_safe(writer: &mut (impl Write + ?Sized), message: &str) {
    match writeln!(writer, "{message}") {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
        Err(_) => {}
    }
}
