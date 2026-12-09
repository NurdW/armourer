//! The request board: what players ask for, and what happens to it.
//!
//! Nothing in here touches the game files. A request that gets approved becomes a row that
//! the staging step (milestone 7) picks up; that separation is deliberate, because the
//! dangerous part is the part you want reviewed twice.

pub mod apply;
pub mod inventory;
pub mod maps;
pub mod queue;
pub mod requests;
pub mod rotation;
pub mod safepath;
pub mod settings;
pub mod snapshot;
pub mod sourcemod_admins;
pub mod stage;
