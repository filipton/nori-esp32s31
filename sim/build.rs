//! esp-emu's co-simulation messages (`proto/esp_cosim.proto`, from github.com/espressif/esp-emulator),
//! compiled without protoc.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto = "proto/esp_cosim.proto";
    println!("cargo:rerun-if-changed={proto}");
    let files = protox::compile([proto], ["proto"])?;
    prost_build::Config::new().compile_fds(files)?;
    Ok(())
}
