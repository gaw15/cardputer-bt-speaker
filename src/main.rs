mod backend;
#[cfg(feature = "gui")]
mod ui;

use backend::Backend;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn main() {
    let backend = Backend::new();

    // Set to true by SIGINT/SIGTERM; the UI loop polls it and exits so that
    // cleanup runs. A second signal while that flag is already set exits at once.
    let term = Arc::new(AtomicBool::new(false));
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut signals = vec![signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM];
    #[cfg(unix)]
    signals.push(signal_hook::consts::SIGHUP);
    for sig in signals {
        let _ = signal_hook::flag::register_conditional_shutdown(sig, 1, term.clone());
        let _ = signal_hook::flag::register(sig, term.clone());
    }

    #[cfg(feature = "gui")]
    {
        let result = ui::run(backend.clone(), term);
        backend.cleanup();
        if let Err(e) = result {
            eprintln!("UI error: {e}");
            std::process::exit(1);
        }
    }

    #[cfg(not(feature = "gui"))]
    {
        eprintln!("Built without gui feature. Rebuild with --features gui");
        let _ = (backend, term);
    }
}
