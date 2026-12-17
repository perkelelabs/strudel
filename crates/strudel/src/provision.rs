use crate::host::{locate_template_assets, random_seed};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use strudel_core::config::{MacOsRelease, VmConfig};
use strudel_core::opencore::patch_opencore_raw_image;

const OSRECOVERY_HOST: &str = "http://osrecovery.apple.com";

pub fn provision_vm<F>(config: &VmConfig, mut on_progress: F) -> Result<(), String>
where
    F: FnMut(&str, u8),
{
    let templates = locate_template_assets().ok_or_else(|| {
        "OpenCore/OVMF templates not found (expected OSX-KVM/OVMF_CODE_4M.fd & OpenCore.qcow2)"
            .to_string()
    })?;

    fs::create_dir_all(&config.data_dir)
        .map_err(|e| format!("failed to create VM dir {}: {e}", config.data_dir.display()))?;

    // Best-effort disable Btrfs CoW on the VM data dir so newly created qcow2 images
    // avoid severe fragmentation and double-CoW I/O overhead (no-op on non-Btrfs).
    let _ = Command::new("chattr")
        .args(["+C", &config.data_dir.to_string_lossy()])
        .status();

    on_progress("Preparing UEFI NVRAM and OpenCore...", 5);
    let ovmf_vars_dst = config.data_dir.join("OVMF_VARS.fd");
    if !ovmf_vars_dst.exists() {
        fs::copy(&templates.ovmf_vars, &ovmf_vars_dst)
            .map_err(|e| format!("failed to copy OVMF_VARS.fd: {e}"))?;
    }

    let opencore_dst = config.data_dir.join("OpenCore.qcow2");
    fs::copy(&templates.opencore_template, &opencore_dst)
        .map_err(|e| format!("failed to copy OpenCore.qcow2: {e}"))?;

    on_progress("Patching OpenCore SMBIOS and display resolution...", 15);
    repatch_opencore_qcow2(&opencore_dst, &config.smbios, &config.display_resolution)?;

    on_progress("Creating virtual macOS disk...", 25);
    let disk_dst = config.data_dir.join("mac_hdd_ng.img");
    if !disk_dst.exists() {
        let status = Command::new("qemu-img")
            .args([
                "create",
                "-f",
                "qcow2",
                &disk_dst.to_string_lossy(),
                &format!("{}G", config.disk_gib),
            ])
            .status()
            .map_err(|e| format!("failed to run qemu-img create: {e}"))?;
        if !status.success() {
            return Err("qemu-img create failed".into());
        }
    }

    let installer_img = config.data_dir.join("BaseSystem.img");
    if !installer_img.exists() {
        // Reuse cached BaseSystem.img if same release is already downloaded locally in ./work
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let local_sonoma_cache = [
            std::env::current_dir()
                .ok()
                .map(|d| d.join("work/BaseSystem.img")),
            home.as_ref()
                .map(|h| h.join("Projects/strudel/work/BaseSystem.img")),
            home.as_ref()
                .map(|h| h.join("Projects/macvm/work/BaseSystem.img")),
        ]
        .into_iter()
        .flatten()
        .find(|p| p.exists());
        if config.release == MacOsRelease::Sonoma14 && local_sonoma_cache.is_some() {
            let local_sonoma_cache = local_sonoma_cache.unwrap();
            on_progress("Cloning cached macOS 14 Sonoma recovery image...", 70);
            fs::copy(local_sonoma_cache, &installer_img)
                .map_err(|e| format!("failed to copy cached BaseSystem.img: {e}"))?;
        } else {
            on_progress("Fetching macOS recovery manifest from Apple...", 30);
            let dmg_path = config.data_dir.join("BaseSystem.dmg");
            let chunklist_path = config.data_dir.join("BaseSystem.chunklist");
            download_apple_recovery(config.release, &dmg_path, &chunklist_path, |pct| {
                let scaled = 30 + ((pct as u16 * 55) / 100) as u8;
                on_progress("Downloading macOS recovery image...", scaled);
            })?;

            on_progress("Converting recovery DMG to raw disk image...", 88);
            convert_dmg_to_img(&dmg_path, &installer_img)?;
        }
    }

    on_progress("Ready", 100);
    Ok(())
}

/// Converts `OpenCore.qcow2` to a temporary raw image, patches `/EFI/OC/config.plist`
/// purely in Rust via `strudel_core::opencore`, and atomically replaces `OpenCore.qcow2`.
pub fn repatch_opencore_qcow2(
    qcow2_path: &Path,
    smbios: &strudel_core::config::SmbiosIdentity,
    resolution: &str,
) -> Result<(), String> {
    let raw_tmp = qcow2_path.with_extension("raw.tmp");
    let qcow2_tmp = qcow2_path.with_extension("qcow2.tmp");
    let status = Command::new("qemu-img")
        .args([
            "convert",
            "-f",
            "qcow2",
            "-O",
            "raw",
            &qcow2_path.to_string_lossy(),
            &raw_tmp.to_string_lossy(),
        ])
        .status()
        .map_err(|e| format!("failed to run qemu-img convert (qcow2->raw): {e}"))?;
    if !status.success() {
        return Err("qemu-img convert qcow2->raw failed".into());
    }

    let patch_res = (|| {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&raw_tmp)
            .map_err(|e| format!("failed to open temp OpenCore raw image: {e}"))?;
        patch_opencore_raw_image(file, smbios, resolution)
    })();

    if let Err(e) = patch_res {
        let _ = fs::remove_file(&raw_tmp);
        return Err(e);
    }

    let status = Command::new("qemu-img")
        .args([
            "convert",
            "-f",
            "raw",
            "-O",
            "qcow2",
            &raw_tmp.to_string_lossy(),
            &qcow2_tmp.to_string_lossy(),
        ])
        .status()
        .map_err(|e| format!("failed to run qemu-img convert (raw->qcow2): {e}"))?;
    let _ = fs::remove_file(&raw_tmp);
    if !status.success() {
        let _ = fs::remove_file(&qcow2_tmp);
        return Err("qemu-img convert raw->qcow2 failed".into());
    }
    fs::rename(&qcow2_tmp, qcow2_path).map_err(|e| {
        let _ = fs::remove_file(&qcow2_tmp);
        format!("failed to replace {}: {e}", qcow2_path.display())
    })?;
    Ok(())
}

fn download_apple_recovery<F>(
    release: MacOsRelease,
    dmg_path: &Path,
    chunklist_path: &Path,
    mut on_pct: F,
) -> Result<(), String>
where
    F: FnMut(u8),
{
    let agent = ureq::AgentBuilder::new()
        .user_agent("InternetRecovery/1.0")
        .build();

    // 1. Obtain Apple recovery session cookie
    let init_resp = agent
        .get(&format!("{OSRECOVERY_HOST}/"))
        .set("Host", "osrecovery.apple.com")
        .set("Connection", "close")
        .call()
        .map_err(|e| format!("Apple recovery session init failed: {e}"))?;
    let cookie = init_resp
        .header("Set-Cookie")
        .and_then(|c| c.split(';').next())
        .ok_or("Apple recovery did not return session cookie")?
        .to_string();

    // 2. Request image metadata for board_id
    let cid = format!("{:016X}", random_seed());
    let k = format!("{:016X}{:016X}", random_seed(), random_seed());
    let fg = format!(
        "{:016X}{:016X}{:016X}{:016X}",
        random_seed(),
        random_seed(),
        random_seed(),
        random_seed()
    );
    let body = format!(
        "cid={cid}\nsn=00000000000000000\nbid={}\nk={k}\nfg={fg}\nos={}\n",
        release.board_id(),
        release.recovery_os_type()
    );

    let meta_resp = agent
        .post(&format!("{OSRECOVERY_HOST}/InstallationPayload/RecoveryImage"))
        .set("Host", "osrecovery.apple.com")
        .set("Cookie", &cookie)
        .set("Content-Type", "text/plain")
        .send_string(&body)
        .map_err(|e| format!("Apple recovery metadata request failed: {e}"))?;
    let meta_text = meta_resp
        .into_string()
        .map_err(|e| format!("failed to read recovery metadata: {e}"))?;

    let mut image_url = None;
    let mut image_sess = None;
    let mut chunk_url = None;
    let mut chunk_sess = None;
    for line in meta_text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().to_string();
            match k.trim() {
                "AU" => image_url = Some(v),
                "AT" => image_sess = Some(v),
                "CU" => chunk_url = Some(v),
                "CT" => chunk_sess = Some(v),
                _ => {}
            }
        }
    }

    let image_url = image_url.ok_or("missing AU (image URL) in Apple recovery response")?;
    let image_sess = image_sess.ok_or("missing AT (image session) in Apple recovery response")?;

    if let (Some(cu), Some(cs)) = (chunk_url, chunk_sess) {
        download_url_with_cookie(&agent, &cu, &cs, chunklist_path, |_| {})?;
    }

    download_url_with_cookie(&agent, &image_url, &image_sess, dmg_path, &mut on_pct)?;

    // Quick SHA-256 check if chunklist is present and valid
    if chunklist_path.exists() {
        verify_chunklist(dmg_path, chunklist_path)?;
    }

    Ok(())
}

fn download_url_with_cookie<F>(
    agent: &ureq::Agent,
    url: &str,
    asset_token: &str,
    dst: &Path,
    mut on_pct: F,
) -> Result<(), String>
where
    F: FnMut(u8),
{
    let resp = agent
        .get(url)
        .set("Cookie", &format!("AssetToken={asset_token}"))
        .call()
        .map_err(|e| format!("download failed for {url}: {e}"))?;

    let total: u64 = resp
        .header("Content-Length")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let mut reader = resp.into_reader();
    let mut file = File::create(dst).map_err(|e| format!("failed to create {}: {e}", dst.display()))?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 255;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("read error while downloading: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("write error while saving download: {e}"))?;
        downloaded += n as u64;
        if total > 0 {
            let pct = ((downloaded * 100) / total).min(100) as u8;
            if pct != last_pct {
                last_pct = pct;
                on_pct(pct);
            }
        }
    }
    Ok(())
}

fn verify_chunklist(dmg_path: &Path, chunklist_path: &Path) -> Result<(), String> {
    let cl = fs::read(chunklist_path).map_err(|e| format!("failed to read chunklist: {e}"))?;
    if cl.len() < 36 || &cl[0..4] != b"CHKL" {
        return Ok(());
    }
    let chunk_count = u64::from_le_bytes(cl[12..20].try_into().unwrap()) as usize;
    let chunk_offset = u64::from_le_bytes(cl[20..28].try_into().unwrap()) as usize;

    let mut f = File::open(dmg_path).map_err(|e| format!("failed to open BaseSystem.dmg: {e}"))?;
    for i in 0..chunk_count {
        let off = chunk_offset + i * 36;
        if off + 36 > cl.len() {
            break;
        }
        let chunk_size = u32::from_le_bytes(cl[off..off + 4].try_into().unwrap()) as usize;
        let expected_hash = &cl[off + 4..off + 36];
        let mut buf = vec![0u8; chunk_size];
        f.read_exact(&mut buf)
            .map_err(|e| format!("DMG truncated at chunk {i}: {e}"))?;
        let digest = Sha256::digest(&buf);
        if digest.as_slice() != expected_hash {
            return Err(format!("Apple chunklist SHA-256 mismatch at chunk {i}"));
        }
    }
    Ok(())
}

fn convert_dmg_to_img(dmg: &Path, img: &Path) -> Result<(), String> {
    // Prefer host dmg2img if installed, otherwise use our Podman strudel-tools helper container
    if let Ok(status) = Command::new("dmg2img")
        .args(["-i", &dmg.to_string_lossy(), &img.to_string_lossy()])
        .status()
    {
        if status.success() {
            return Ok(());
        }
    }
    let dir = dmg.parent().ok_or("invalid DMG path")?;
    let status = Command::new("podman")
        .args([
            "run",
            "--rm",
            "-v",
            &format!("{}:/work:Z", dir.display()),
            "localhost/strudel-tools",
            "dmg2img",
            "-i",
            "/work/BaseSystem.dmg",
            "/work/BaseSystem.img",
        ])
        .status()
        .map_err(|e| format!("failed to convert BaseSystem.dmg via dmg2img/podman: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("BaseSystem.dmg conversion failed".into())
    }
}
