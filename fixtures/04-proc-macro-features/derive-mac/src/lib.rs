extern crate proc_macro;

#[proc_macro]
pub fn shout(_input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    "println!(\"proc macro says hi\");".parse().unwrap()
}
