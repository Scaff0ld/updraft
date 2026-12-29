// rustc defines target_os/target_arch cfgs for the host target by itself.
#[cfg(not(target_os = "windows"))]
compile_error!("missing --cfg target_os=\"windows\"");

fn main() {
    #[cfg(windows)]
    println!("windows dep says: {}", winonly::msg());
    #[cfg(target_arch = "x86_64")]
    println!("x86_64");
}
