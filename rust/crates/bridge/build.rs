fn main() {
    println!("cargo:rerun-if-env-changed=ESCRIBA_LICENSE_PUBKEY");
    println!("cargo:rerun-if-env-changed=ESCRIBA_DEFAULT_RELAY");
    napi_build::setup();
}
