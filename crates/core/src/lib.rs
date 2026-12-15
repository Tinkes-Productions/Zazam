//! Core building blocks for Zazam: finding and opening game processes,
//! anti-cheat checks, reading, searching and freezing their memory from
//! outside, pointer paths and AOB patterns, and loading and checking mod
//! files.

pub mod anticheat;
pub mod aob;
pub mod creation;
pub mod draft;
mod error;
pub mod freeze;
pub mod frostbite;
pub mod godot;
pub mod guided;
pub mod hotkey;
pub mod il2cpp;
pub mod memory;
pub mod modfile;
pub mod pointer;
pub mod process;
pub mod reengine;
pub mod rtti;
pub mod search;
pub mod signature;
pub mod source;
pub mod steam;
pub mod unreal;
pub mod value;
pub mod value_names;

pub use error::{Error, Result};
