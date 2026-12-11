fn main() {
    println!("cargo:rerun-if-changed=../VERSION");
    let version = include_str!("../VERSION").trim();

    assert_eq!(
        version,
        env!("CARGO_PKG_VERSION"),
        "Package and project versions must match"
    );
}
