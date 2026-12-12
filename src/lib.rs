//! Cookfile: an open-source, MCP-first recipe and meal-planning backend.
//!
//! One binary serves the MCP endpoint, a small read-only web UI, and an admin CLI,
//! over one SQLite file. See `docs/PHASE_0_SPEC.md` for the design.

pub mod auth;
pub mod config;
pub mod core;
pub mod mcp;
pub mod server;
pub mod store;
pub mod web;
