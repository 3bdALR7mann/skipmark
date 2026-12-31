//! Reads names of files, one in a line, and tells how many neighbours the engine finds for each. tests/library_check.py asks it.
use skipmark::names::neighbours;

fn main() {
    for file in std::io::stdin().lines() {
        println!("{}", neighbours(&file.expect("a name"), &mut Vec::new()).len());
    }
}
