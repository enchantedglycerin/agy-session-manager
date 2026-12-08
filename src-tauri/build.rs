fn main() {
    for var in [
        "AGY_OAUTH_PERSONAL_CLIENT_ID",
        "AGY_OAUTH_PERSONAL_CLIENT_SECRET",
        "AGY_OAUTH_BUSINESS_CLIENT_ID",
        "AGY_OAUTH_BUSINESS_CLIENT_SECRET",
        "AGY_OAUTH_WIF_CLIENT_ID",
        "AGY_USER_AGENT",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    tauri_build::build();
}
