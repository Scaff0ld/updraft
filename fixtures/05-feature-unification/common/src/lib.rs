pub fn features() -> Vec<&'static str> {
    let mut result = Vec::new();
    #[cfg(feature = "a")]
    result.push("a");
    #[cfg(feature = "b")]
    result.push("b");
    result
}
