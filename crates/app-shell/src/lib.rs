//! SwiftPin (`瞬贴`) Application Shell Library.
//!
//! Exposes all core shell modules alongside the JS scripting engine, portable/cloud config sync,
//! 13-tab lazy Settings UI, and 9 lazy utility/Pro feature windows.

pub mod clipboard;
mod dialog_style;
pub mod feature_windows;
pub mod floating_ball;
pub mod global_mouse;
pub mod history;
pub mod hotkeys;
pub mod longshot_ui;
pub mod memory_reaper;
pub mod recording_ui;
pub mod script_engine;
pub mod settings_ui;
pub mod sync;
pub mod tray;
pub mod ui_contract;
pub mod updater;
