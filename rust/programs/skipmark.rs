//! The command line program.
fn main() {
    skipmark::sys::step_back();
    skipmark::sys::leave(skipmark::cli::run())
}
