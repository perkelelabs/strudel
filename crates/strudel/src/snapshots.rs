use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub id: String,
    pub tag: String,
    pub vm_size: String,
    pub date: String,
}

pub fn list_snapshots(disk_path: &Path) -> Result<Vec<SnapshotInfo>, String> {
    let out = Command::new("qemu-img")
        .args(["snapshot", "-l", &disk_path.to_string_lossy()])
        .output()
        .map_err(|e| format!("failed to run qemu-img snapshot -l: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(parse_snapshot_list(&String::from_utf8_lossy(&out.stdout)))
}

pub fn create_snapshot(disk_path: &Path, name: &str) -> Result<(), String> {
    let clean = sanitize_tag(name)?;
    let out = Command::new("qemu-img")
        .args(["snapshot", "-c", &clean, &disk_path.to_string_lossy()])
        .output()
        .map_err(|e| format!("failed to run qemu-img snapshot -c: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn restore_snapshot(disk_path: &Path, tag: &str) -> Result<(), String> {
    let out = Command::new("qemu-img")
        .args(["snapshot", "-a", tag, &disk_path.to_string_lossy()])
        .output()
        .map_err(|e| format!("failed to run qemu-img snapshot -a: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn delete_snapshot(disk_path: &Path, tag: &str) -> Result<(), String> {
    let out = Command::new("qemu-img")
        .args(["snapshot", "-d", tag, &disk_path.to_string_lossy()])
        .output()
        .map_err(|e| format!("failed to run qemu-img snapshot -d: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn sanitize_tag(raw: &str) -> Result<String, String> {
    let tag: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if tag.is_empty() {
        Err("Snapshot name cannot be empty".into())
    } else {
        Ok(tag)
    }
}

fn parse_snapshot_list(stdout: &str) -> Vec<SnapshotInfo> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Snapshot list:")
            || trimmed.starts_with("ID")
        {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 5 {
            out.push(SnapshotInfo {
                id: parts[0].to_string(),
                tag: parts[1].to_string(),
                vm_size: parts[2].to_string(),
                date: format!("{} {}", parts[3], parts[4]),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qemu_img_snapshot_table() {
        let sample = "\
Snapshot list:
ID      TAG               VM_SIZE                DATE     VM_CLOCK     ICOUNT
1       fresh-sonoma        0 B 2026-12-05 12:30:11 00:00:00.000          0
2       pre-apple-id      12 MiB 2026-12-05 13:02:44 00:12:03.100          0
";
        let list = parse_snapshot_list(sample);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].tag, "fresh-sonoma");
        assert_eq!(list[1].tag, "pre-apple-id");
    }
}
