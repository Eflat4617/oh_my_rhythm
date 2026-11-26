//! How the Android app's process ends (`RunEvent::Exit`, `lib.rs`).
//!
//! Tauri ends a finished app with `std::process::exit` on the Rust thread
//! that runs its event loop (tao's `EventLoop::run`), after the activity is
//! gone. On Android that is not the thread the system runs the activity on:
//! the C library's `exit` runs every loaded library's static destructors
//! while the main thread and the WebView's threads still run, one of them
//! then locks a mutex a destructor has destroyed, and bionic aborts it with
//! `FORTIFY: pthread_mutex_lock called on a destroyed mutex` (after the exit
//! of a restore, B30). Nothing of the app needs those destructors: SQLite has
//! committed what it wrote, the data folder's lock is the kernel's, and
//! Rust's own exit runs no destructors either; Android itself ends cached
//! processes without them. So once the app's exit work is done, the process
//! ends at once with `_exit`, as `docs/ANDROID.md` ("Ending the process")
//! records.
use std::io::Write;

/// Ends the process when dropped: at the end of the exit work, also when it
/// returns early.
pub(crate) struct EndOnDrop;

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        end();
    }
}

fn end() -> ! {
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    // SAFETY: `_exit` takes no pointer and only ends the process.
    unsafe { libc::_exit(0) }
}
