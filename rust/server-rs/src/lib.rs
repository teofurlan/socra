//! Hand-written Rust port of the Socra server units that `rust-anything bridge` cannot record
//! (`rust/DECISIONS.md`, ADR-009). A library until the lift, when it becomes the server binary.

pub mod agent_registry;
pub mod domain;
pub mod ports;
pub mod pyfmt;
pub mod socra_tools;
pub mod walkthrough;
