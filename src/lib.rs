//! Git-Mirror: copies the releases of a repository into one of your own and keeps it up to date.
//! The desktop program (`main.rs`) and the Android app (`android/native`) share this library.

pub mod account;
pub mod battery;
mod bell;
pub mod bigfiles;
#[cfg(not(target_os = "android"))]
pub mod app;
pub mod config;
pub mod controller;
pub mod errors;
pub mod lan;
pub mod live;
pub mod metered;
pub mod pair;
#[cfg(not(target_os = "android"))]
pub mod notify;
pub mod platform;
pub mod selfquit;
pub mod stats;
pub mod store;
pub mod timefmt;
#[cfg(not(target_os = "android"))]
pub mod tray;
pub mod update;
#[cfg(windows)]
mod window;
#[macro_use]
pub mod sync;
pub mod cache;
pub mod gitops;
pub mod issues;

#[cfg(target_os = "android")]
pub mod android;
#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(not(target_os = "android"))]
mod single;
#[cfg(not(target_os = "android"))]
pub use desktop::run_desktop;

// Only here to switch on OpenSSL's "vendored" build for libgit2 on Linux and Android
#[cfg(any(target_os = "linux", target_os = "android"))]
use openssl as _;
