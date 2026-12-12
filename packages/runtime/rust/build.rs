fn main() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return;
    }
    uniffi::generate_scaffolding("src/api.udl").expect("generate runtime UniFFI scaffolding");
}
