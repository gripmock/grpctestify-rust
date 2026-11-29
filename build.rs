use std::process::Command;

#[cfg(any(feature = "proto-build", feature = "test-servers"))]
use std::env;

#[cfg(any(feature = "proto-build", feature = "test-servers"))]
fn use_vendored_protoc() -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        env::set_var("PROTOC", protoc_bin_vendored::protoc_bin_path()?);
    }
    Ok(())
}

#[cfg(feature = "proto-build")]
fn compile_main_protos() -> Result<(), Box<dyn std::error::Error>> {
    use_vendored_protoc()?;

    let out_dir = std::path::PathBuf::from(env::var("OUT_DIR")?);
    tonic_prost_build::configure()
        .file_descriptor_set_path(out_dir.join("helloworld_descriptor.bin"))
        .compile_protos(&["tests/server/helloworld.proto"], &["tests/server"])?;
    Ok(())
}

#[cfg(not(feature = "proto-build"))]
fn compile_main_protos() -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

#[cfg(feature = "test-servers")]
fn compile_test_server_protos() -> Result<(), Box<dyn std::error::Error>> {
    use_vendored_protoc()?;

    let proto_dir = std::path::Path::new("tests/servers/proto");
    if !proto_dir.exists() {
        return Ok(());
    }

    let mut proto_files = std::fs::read_dir(proto_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "proto"))
        .collect::<Vec<_>>();
    proto_files.sort();
    if proto_files.is_empty() {
        return Ok(());
    }

    for proto in &proto_files {
        println!("cargo:rerun-if-changed={}", proto.display());
    }

    let out_dir = std::path::PathBuf::from(env::var("OUT_DIR")?);
    tonic_prost_build::configure()
        .file_descriptor_set_path(out_dir.join("test_servers_descriptor.bin"))
        .compile_protos(&proto_files, &[proto_dir.to_path_buf()])?;
    Ok(())
}

#[cfg(not(feature = "test-servers"))]
fn compile_test_server_protos() -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    compile_main_protos()?;
    compile_test_server_protos()?;
    println!("cargo:rerun-if-changed=web/dist/");

    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=GRPCTESTIFY_BUILD_TARGET={target}");
    if target.ends_with("-windows-msvc") {
        println!("cargo:rustc-link-arg-bin=grpctestify=/STACK:8388608");
    } else if target.ends_with("-windows-gnu") {
        println!("cargo:rustc-link-arg-bin=grpctestify=-Wl,--stack,8388608");
    }

    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let version = Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=GRPCTESTIFY_RUSTC_VERSION={version}");
    println!("cargo:rerun-if-changed=Cargo.lock");
    Ok(())
}
