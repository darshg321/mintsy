//! The library of parts, packed into the program.
include!(concat!(env!("OUT_DIR"), "/library.rs"));

/// Makes models and entries known. Before a board is loaded.
pub fn unpack() {
    linked::register();
    #[cfg(target_arch = "wasm32")]
    for (path, bytes) in FILES {
        host::memory::place(path, *bytes);
    }
}
