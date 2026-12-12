use std::time::Duration;

pub const BUDGET: Duration = Duration::from_millis(600);
pub const MAX_BYTES: usize = 64 * 1024;
pub const READY: [u8; 4] = *b"CLN1";
