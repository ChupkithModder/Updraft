#![allow(clippy::too_many_arguments, clippy::missing_safety_doc)]
#[cfg_attr(target_os = "linux", path = "linux/apps.rs")]
pub mod apps;
pub mod agent;
pub mod provider;
pub mod brain;
#[cfg_attr(target_os = "linux", path = "linux/capture.rs")]
pub mod capture;
pub mod config;
pub mod engine;
pub mod film;
pub mod games;
#[cfg(target_os = "linux")]
#[path = "linux/x.rs"]
pub mod x;
#[cfg(target_os = "linux")]
#[path = "linux/paint.rs"]
mod paint;
#[cfg_attr(target_os = "linux", path = "linux/gpu.rs")]
pub mod gpu;
#[cfg_attr(target_os = "linux", path = "linux/input.rs")]
pub mod input;
#[cfg_attr(target_os = "linux", path = "linux/ipc.rs")]
pub mod ipc;
pub mod job;
pub mod judge;
pub mod lessons;
pub mod mcp;
pub mod motion;
pub mod play;
pub mod playtest;
pub mod quick;
pub mod reflex;
pub mod script;
pub mod spot;
pub mod track;
#[cfg_attr(target_os = "linux", path = "linux/ui.rs")]
pub mod ui;
#[cfg_attr(target_os = "linux", path = "linux/uia.rs")]
pub mod uia;
pub mod util;
pub mod voice;
