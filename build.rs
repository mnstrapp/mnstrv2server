use std::{fs, io::Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    generate_protos()?;
    generate_level_xp();
    generate_mnstr_xp();
    Ok(())
}

fn generate_protos() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let descriptor_path = out_dir.join("descriptor.bin");
    tonic_prost_build::configure()
        .file_descriptor_set_path(descriptor_path)
        .build_server(true)
        .compile_protos(
            &[
                "mnstrapp/mnstrv2proto/users.proto",
                "mnstrapp/mnstrv2proto/session.proto",
                "mnstrapp/mnstrv2proto/mnstr.proto",
                "mnstrapp/mnstrv2proto/wallets.proto",
                "mnstrapp/mnstrv2proto/battles.proto",
            ],
            &["mnstrapp/mnstrv2proto"],
        )?;
    Ok(())
}

fn generate_level_xp() {
    let mut levels = vec![];
    levels.push(0);
    levels.push(100);
    for i in 2..101 {
        let previous_xp = levels[i - 1];
        let xp = (previous_xp + ((previous_xp as f64).log10() * 100.0).ceil() as i32) as i32;
        levels.push(xp);
    }
    let ouput = format!("pub const XP_FOR_LEVEL: [i32; 101] = {:?};", levels);
    let mut file = fs::File::create("src/models/generated/level_xp.rs").unwrap();
    file.write_all(ouput.as_bytes()).unwrap();
}

fn generate_mnstr_xp() {
    let mut levels = vec![];
    levels.push(50);
    for i in 1..101 {
        let previous_xp = levels[i - 1];
        let xp = (previous_xp + ((previous_xp as f64).log10() * 10.0).ceil() as i32) as i32;
        levels.push(xp);
    }
    let ouput = format!("pub const XP_FOR_LEVEL: [i32; 101] = {:?};", levels);
    let mut file = fs::File::create("src/models/generated/mnstr_xp.rs").unwrap();
    file.write_all(ouput.as_bytes()).unwrap();
}
