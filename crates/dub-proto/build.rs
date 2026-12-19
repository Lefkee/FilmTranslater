fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os("PROTOC").is_none() {
        // Build scripti tek iş parçacığında çalışır; güvenli olduğunu biliyoruz.
        unsafe { std::env::set_var("PROTOC", protoc_bin_vendored::protoc_bin_path()?) };
    }
    tonic_prost_build::configure()
        .build_server(true)
        .build_client(true)
        .compile_protos(&["proto/dub.proto"], &["proto"])?;
    println!("cargo:rerun-if-changed=proto/dub.proto");
    Ok(())
}
