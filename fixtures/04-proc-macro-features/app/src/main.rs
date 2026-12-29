fn main() {
    derive_mac::shout!();
    #[cfg(feature = "extra")]
    println!("extra feature enabled");
}
