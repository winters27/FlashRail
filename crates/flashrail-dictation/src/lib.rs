//! Out-of-process local speech transcription worker (`flashrail-dictation.exe`).
//!
//! Runs ONNX Runtime models (Cohere Transcribe 2 Nano and Parakeet TDT 0.6B v3)
//! in a dedicated child process so the main app process carries zero ONNX code
//! and reclaims model memory immediately when the worker exits.

pub mod cohere;
pub mod parakeet;
pub mod protocol;
pub mod worker;
