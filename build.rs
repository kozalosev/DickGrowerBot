fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Recompile when localization files change, so the `i18n!` macro
    // (which embeds `locales/*.yml` at compile time) picks up edits.
    println!("cargo:rerun-if-changed=locales");

    // The release autometrics reports in `build_info`: its macro reads `AUTOMETRICS_VERSION` while
    // this crate compiles. The `BOT_VERSION` build argument, or `dev` without one.
    println!("cargo:rerun-if-env-changed=BOT_VERSION");
    let version = std::env::var("BOT_VERSION").unwrap_or_else(|_| "dev".to_owned());
    println!("cargo:rustc-env=AUTOMETRICS_VERSION={version}");

    // The commit it was built from, the same way: `BOT_COMMIT` becomes `AUTOMETRICS_COMMIT`.
    println!("cargo:rerun-if-env-changed=BOT_COMMIT");
    if let Ok(commit) = std::env::var("BOT_COMMIT") {
        println!("cargo:rustc-env=AUTOMETRICS_COMMIT={commit}");
    }

    // Generate the gRPC client for the user-service microservice from the
    // vendored proto contract (the `user-service-proto` git submodule), and the server
    // for the tests' fake service.
    // Requires `protoc` to be available at build time.
    let proto = "user-service-proto/service.proto";
    if std::path::Path::new(proto).exists() {
        println!("cargo:rerun-if-changed=user-service-proto");
        tonic_prost_build::configure()
            .build_server(true)
            .server_mod_attribute(".", "#[cfg(test)]")
            .compile_protos(&[proto], &["user-service-proto"])?;
    } else {
        // The submodule isn't checked out (e.g. cargo-chef's dependency-only "cook"
        // stage, which only reconstructs manifests). Skip codegen here; the real
        // build has the submodule and runs it. Remember to `git submodule update --init`.
        println!("cargo:warning=user-service-proto/service.proto not found; skipping gRPC codegen (run `git submodule update --init`)");
    }

    Ok(())
}
