//! SIGTERM / SIGINT (Ctrl-C) handling shared by `serve` and `watch`.

use std::io;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::flag;

/// Makes the first SIGTERM or SIGINT set `stop`, so the command can finalize its files.
/// A second one exits immediately, in case that clean-up is stuck.
pub fn install(stop: &Arc<AtomicBool>) -> io::Result<()> {
    let received = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGINT] {
        // Order matters: this checks `received` before the next line sets it.
        flag::register_conditional_shutdown(signal, 1, Arc::clone(&received))?;
        flag::register(signal, Arc::clone(&received))?;
        flag::register(signal, Arc::clone(stop))?;
    }
    Ok(())
}
