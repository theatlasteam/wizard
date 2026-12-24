use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/wizard.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => {
            println!("cargo:warning=CARGO_MANIFEST_DIR unavailable: {err}");
            return;
        }
    };
    let ico_path = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("wizard.ico");
    if !ico_path.is_file() {
        println!(
            "cargo:warning=Windows icon file not found at {}; skipping resource embedding",
            ico_path.display()
        );
        return;
    }
    let ico_canonical = fs::canonicalize(&ico_path).unwrap_or(ico_path);
    let ico_rc_path = ico_canonical.to_string_lossy().replace('\\', "/");

    let out_dir = match env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(err) => {
            println!("cargo:warning=OUT_DIR unavailable: {err}");
            return;
        }
    };
    let rc_path = out_dir.join("wizard.rc");
    let rc_content = format!("1 ICON \"{ico_rc_path}\"\n");
    if let Err(err) = fs::write(&rc_path, rc_content) {
        println!("cargo:warning=Failed writing {}: {err}", rc_path.display());
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        let res_path = out_dir.join("wizard.res");
        if try_rc_exe(&rc_path, &res_path) || try_llvm_rc(&rc_path, &res_path) {
            println!("cargo:rustc-link-arg={}", res_path.display());
            return;
        }
        println!(
            "cargo:warning=No Windows resource compiler (rc.exe or llvm-rc) found; wizard.exe will omit embedded icon"
        );
    } else {
        let obj_path = out_dir.join("wizard_res.o");
        if try_windres(&rc_path, &obj_path) {
            println!("cargo:rustc-link-arg={}", obj_path.display());
            return;
        }
        println!(
            "cargo:warning=No Windows resource compiler (windres) found; wizard.exe will omit embedded icon"
        );
    }
}

fn try_rc_exe(rc_path: &Path, res_path: &Path) -> bool {
    let mut candidates = vec![PathBuf::from("rc.exe"), PathBuf::from("rc")];
    if let Ok(sdk_dir) = env::var("WindowsSdkDir")
        && let Ok(sdk_ver) = env::var("WindowsSDKVersion")
    {
        let ver = sdk_ver.trim_end_matches(['\\', '/']);
        let base = Path::new(&sdk_dir).join("bin").join(ver);
        candidates.push(base.join("x64").join("rc.exe"));
        candidates.push(base.join("x86").join("rc.exe"));
    }
    for bin in candidates {
        let ok = Command::new(&bin)
            .arg("/nologo")
            .arg("/fo")
            .arg(res_path)
            .arg(rc_path)
            .status()
            .is_ok_and(|s| s.success());
        if ok && res_path.is_file() {
            return true;
        }
    }
    false
}

fn try_llvm_rc(rc_path: &Path, res_path: &Path) -> bool {
    let ok = Command::new("llvm-rc")
        .arg("/fo")
        .arg(res_path)
        .arg(rc_path)
        .status()
        .is_ok_and(|s| s.success());
    ok && res_path.is_file()
}

fn try_windres(rc_path: &Path, obj_path: &Path) -> bool {
    for bin in ["x86_64-w64-mingw32-windres", "windres"] {
        let ok = Command::new(bin)
            .args(["-O", "coff", "-o"])
            .arg(obj_path)
            .arg(rc_path)
            .status()
            .is_ok_and(|s| s.success());
        if ok && obj_path.is_file() {
            return true;
        }
    }
    false
}
