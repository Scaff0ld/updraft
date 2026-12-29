fn main() {
    let features = common::features();
    assert!(features.contains(&"a"), "missing feature a: {features:?}");
    assert!(features.contains(&"b"), "missing feature b: {features:?}");
    println!("unified: {features:?}");
}
