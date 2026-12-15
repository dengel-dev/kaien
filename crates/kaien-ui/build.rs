fn main() {
    // include_dir! does not reliably invalidate an existing binary after
    // SvelteKit changes the names of its hashed assets.
    println!("cargo:rerun-if-changed=../../ui/build");
}
