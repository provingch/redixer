/// Migrations are embedded at compile time, but Cargo does not notice a new
/// file in that directory unless it is told to watch it.
fn main() {
    println!("cargo:rerun-if-changed=../../migrations");
}
