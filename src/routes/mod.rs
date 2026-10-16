//! Modules de routes HTTP (un par domaine) — extraits de `main.rs` le
//! 24/09/2026. Chaque module expose ses handlers en `pub(crate)` et
//! `main.rs` ne garde que la TABLE DE ROUTAGE.

pub(crate) mod audio;
pub(crate) mod kits;
pub(crate) mod learn;
pub(crate) mod live;
pub(crate) mod metro;
pub(crate) mod misc;
pub(crate) mod pdf_import;
pub(crate) mod play;
pub(crate) mod render;
pub(crate) mod mpe;
pub(crate) mod telemetry;
