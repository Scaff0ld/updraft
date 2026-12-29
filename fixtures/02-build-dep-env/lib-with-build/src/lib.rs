pub fn own_value() -> &'static str {
    #[cfg(has_meta)]
    {
        "has-meta"
    }
    #[cfg(not(has_meta))]
    {
        "no-meta"
    }
}
