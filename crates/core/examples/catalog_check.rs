//! Prints every catalog entry as `id<TAB>url` so the links can be verified.
fn main() {
    for entry in jp_tv_core::dictionary::catalog() {
        println!("{}\t{}", entry.id, entry.url);
    }
}
