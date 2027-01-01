//! What VibeConsole is doing, apart from how it is shown (ADR 0002): the run mode, the agents,
//! the lights beside the Akai's, and what each page lists. The terminal draws it and reads
//! keys; the app will ask the same code.
pub mod agents;
pub mod changes;
pub mod controls;
pub mod dictation;
pub mod families;
pub mod features;
pub mod gather;
pub mod lights;
pub mod pages;
pub mod pause;
pub mod problems;
pub mod run_mode;
pub mod settle;
