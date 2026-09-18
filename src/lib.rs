//! What hogs the disk: a parallel folder scanner for macOS with a saved tree,
//! FSEvents-based resume, and a size history that flags folders growing back.

pub mod cache;
pub mod cat;
pub mod changes;
pub mod dir;
pub mod history;
pub mod scan;
