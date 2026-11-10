//! winsol-bridge: WinSol's Native Messaging host.
//!
//! Chrome starts this program when the extension calls `connectNative("com.winsol.bridge")`.
//! It listens on `$WINSOL_HOME/pipeline.sock` and `$WINSOL_HOME/engine.sock`, authenticates one
//! client per socket with a per-role token, and forwards `winsol-protocol/1` messages between the
//! extension (stdin/stdout, length-prefixed) and the clients (one JSON object per line).
//!
//! The bridge checks shape, size and which message types may travel in which direction on
//! which channel. Full field validation happens again in the extension. See
//! `docs/extension/PROTOCOL.md`.

pub mod framing;
pub mod policy;
pub mod token;
